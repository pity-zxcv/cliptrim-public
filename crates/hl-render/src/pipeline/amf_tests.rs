use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct LiveCounts {
    component_handles: AtomicUsize,
    context_handles: AtomicUsize,
    surface_handles: AtomicUsize,
    texture_handles: AtomicUsize,
}

struct MockTexture {
    counts: Arc<LiveCounts>,
}

impl MockTexture {
    fn new(counts: &Arc<LiveCounts>) -> Self {
        counts.texture_handles.fetch_add(1, Ordering::SeqCst);
        Self {
            counts: Arc::clone(counts),
        }
    }
}

impl Clone for MockTexture {
    fn clone(&self) -> Self {
        Self::new(&self.counts)
    }
}

impl Drop for MockTexture {
    fn drop(&mut self) {
        self.counts.texture_handles.fetch_sub(1, Ordering::SeqCst);
    }
}

struct MockSurface {
    pts: i64,
    counts: Arc<LiveCounts>,
}

impl MockSurface {
    fn new(pts: i64, counts: &Arc<LiveCounts>) -> Self {
        counts.surface_handles.fetch_add(1, Ordering::SeqCst);
        Self {
            pts,
            counts: Arc::clone(counts),
        }
    }
}

impl Clone for MockSurface {
    fn clone(&self) -> Self {
        Self::new(self.pts, &self.counts)
    }
}

impl Drop for MockSurface {
    fn drop(&mut self) {
        self.counts.surface_handles.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy)]
enum SubmitBehavior {
    Accept,
    AlwaysInputFull,
}

#[derive(Clone, Copy)]
enum OutputBehavior {
    EncodeAcceptedInputs,
    EofAfterSubmissions(usize),
}

#[derive(Clone, Copy)]
enum DrainBehavior {
    Succeed,
    Fail(AMFError),
}

#[derive(Clone, Copy)]
enum OutputKind {
    Good,
    CastError,
    NullBuffer,
}

#[derive(Clone, Copy)]
struct MockBehavior {
    submit: SubmitBehavior,
    output: OutputBehavior,
    output_kind: OutputKind,
    drain: DrainBehavior,
}

#[derive(Default)]
struct MockInner {
    accepted_inputs: usize,
    drain_calls: usize,
    component_terminate_calls: usize,
    context_terminate_calls: usize,
    outputs: VecDeque<(i64, OutputKind)>,
}

struct MockState {
    behavior: MockBehavior,
    inner: Mutex<MockInner>,
}

struct MockComponent {
    state: Arc<MockState>,
    counts: Arc<LiveCounts>,
}

impl MockComponent {
    fn new(state: &Arc<MockState>, counts: &Arc<LiveCounts>) -> Self {
        counts.component_handles.fetch_add(1, Ordering::SeqCst);
        Self {
            state: Arc::clone(state),
            counts: Arc::clone(counts),
        }
    }
}

impl Clone for MockComponent {
    fn clone(&self) -> Self {
        Self::new(&self.state, &self.counts)
    }
}

impl Drop for MockComponent {
    fn drop(&mut self) {
        self.counts.component_handles.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AmfComponentIo for MockComponent {
    type Surface = MockSurface;
    type Output = MockOutput;

    fn submit_input(&self, surface: &Self::Surface) -> Result<(), AMFError> {
        let mut inner = self.state.inner.lock().unwrap();
        match self.state.behavior.submit {
            SubmitBehavior::Accept => {
                inner.accepted_inputs += 1;
                if matches!(
                    self.state.behavior.output,
                    OutputBehavior::EncodeAcceptedInputs
                ) {
                    inner
                        .outputs
                        .push_back((surface.pts, self.state.behavior.output_kind));
                }
                Ok(())
            }
            SubmitBehavior::AlwaysInputFull => Err(AMFError::InputFull),
        }
    }

    fn query_output(&self) -> Result<Self::Output, AMFError> {
        let mut inner = self.state.inner.lock().unwrap();
        if let Some((pts, kind)) = inner.outputs.pop_front() {
            return Ok(MockOutput { pts, kind });
        }
        if let OutputBehavior::EofAfterSubmissions(limit) = self.state.behavior.output
            && inner.accepted_inputs >= limit
        {
            return Err(AMFError::Eof);
        }
        if inner.drain_calls > 0 {
            return Err(AMFError::Eof);
        }
        Err(AMFError::Repeat)
    }

    fn drain(&self) -> Result<(), AMFError> {
        let mut inner = self.state.inner.lock().unwrap();
        inner.drain_calls += 1;
        match self.state.behavior.drain {
            DrainBehavior::Succeed => Ok(()),
            DrainBehavior::Fail(error) => Err(error),
        }
    }

    fn terminate(&self) -> Result<(), AMFError> {
        self.state.inner.lock().unwrap().component_terminate_calls += 1;
        Ok(())
    }
}

struct MockInputContext {
    state: Arc<MockState>,
    counts: Arc<LiveCounts>,
}

impl MockInputContext {
    fn new(state: &Arc<MockState>, counts: &Arc<LiveCounts>) -> Self {
        counts.context_handles.fetch_add(1, Ordering::SeqCst);
        Self {
            state: Arc::clone(state),
            counts: Arc::clone(counts),
        }
    }
}

impl Drop for MockInputContext {
    fn drop(&mut self) {
        self.counts.context_handles.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AmfInputContext<MockTexture> for MockInputContext {
    type Surface = MockSurface;

    fn create_surface(
        &self,
        _texture: &MockTexture,
        pts: i64,
        _duration: i64,
    ) -> Result<Self::Surface> {
        Ok(MockSurface::new(pts, &self.counts))
    }

    fn terminate(&self) -> Result<(), AMFError> {
        self.state.inner.lock().unwrap().context_terminate_calls += 1;
        Ok(())
    }
}

struct MockOutput {
    pts: i64,
    kind: OutputKind,
}

impl AmfOutputData for MockOutput {
    fn pts(&self) -> i64 {
        self.pts
    }

    fn write_access_unit<W: AmfOutputWriter + ?Sized>(&self, writer: &mut W) -> Result<()> {
        match self.kind {
            OutputKind::Good => writer.write_access_unit(&[0, 0, 1, 0x65]),
            OutputKind::CastError => anyhow::bail!("AMF output is not a buffer"),
            OutputKind::NullBuffer => {
                anyhow::bail!("AMF output buffer is not host-visible")
            }
        }
    }
}

struct MockWriter {
    fail_write: bool,
}

impl MockWriter {
    fn new(path: &Path, fail_write: bool) -> Self {
        std::fs::write(path, b"incomplete mock output").unwrap();
        Self { fail_write }
    }
}

impl AmfOutputWriter for MockWriter {
    fn write_access_unit(&mut self, _bytes: &[u8]) -> Result<()> {
        if self.fail_write {
            anyhow::bail!("injected output write failure");
        }
        Ok(())
    }

    fn finish(self) -> Result<()> {
        Ok(())
    }
}

type MockCore = AmfEncoderCore<MockComponent, MockInputContext, MockTexture>;

struct Harness {
    core: MockCore,
    counts: Arc<LiveCounts>,
    state: Arc<MockState>,
    path: PathBuf,
    dir: PathBuf,
}

fn harness(behavior: MockBehavior, writer_fails: bool, queue_depth: usize) -> Harness {
    let dir = std::env::temp_dir().join(format!(
        "hl-render-amf-injection-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("out.mp4");
    let counts = Arc::new(LiveCounts::default());
    let state = Arc::new(MockState {
        behavior,
        inner: Mutex::new(MockInner::default()),
    });
    let input_context = MockInputContext::new(&state, &counts);
    let component = MockComponent::new(&state, &counts);
    let writer = MockWriter::new(&path, writer_fails);
    let core: MockCore = AmfEncoderCore::from_parts(
        input_context,
        component,
        writer,
        path.clone(),
        AmfEncoderSettings {
            codec: crate::amf::AmfCodec::H264,
            bit_depth: 8,
            transfer: hl_editlist::OutputTransfer::Sdr,
            width: 2,
            height: 2,
            fps_num: 60,
            fps_den: 1,
            bitrate: 1_000_000,
            preset: AmfPreset::TranscodingSpeed,
            queue_depth,
        },
        AmfEncoderStats::default(),
        Duration::from_millis(500),
        Duration::from_millis(2_000),
    )
    .unwrap();
    Harness {
        core,
        counts,
        state,
        path,
        dir,
    }
}

fn write_mock_frame(core: &mut MockCore, counts: &Arc<LiveCounts>) -> Result<()> {
    let texture = MockTexture::new(counts);
    core.write_frame(&texture)
}

fn wait_for_output_error(core: &MockCore) -> String {
    for _ in 0..1_000 {
        if let Some(error) = core.shared.lock().output_error.clone() {
            return error;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("timed out waiting for the injected output error");
}

fn wait_for_in_flight(core: &MockCore, expected: usize) {
    for _ in 0..1_000 {
        if core.in_flight() == expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!(
        "timed out waiting for in-flight count {expected}, got {}",
        core.in_flight()
    );
}

fn assert_terminated(state: &Arc<MockState>) {
    let inner = state.inner.lock().unwrap();
    assert!(
        inner.component_terminate_calls > 0,
        "component was not terminated"
    );
    assert!(
        inner.context_terminate_calls > 0,
        "context was not terminated"
    );
}

fn assert_released(counts: &Arc<LiveCounts>) {
    assert_eq!(
        counts.component_handles.load(Ordering::SeqCst),
        0,
        "component handles are still live"
    );
    assert_eq!(
        counts.context_handles.load(Ordering::SeqCst),
        0,
        "context handles are still live"
    );
    assert_eq!(
        counts.surface_handles.load(Ordering::SeqCst),
        0,
        "pending surfaces are still live"
    );
    assert_eq!(
        counts.texture_handles.load(Ordering::SeqCst),
        0,
        "pending textures are still live"
    );
}

fn assert_cleanly_released(
    counts: &Arc<LiveCounts>,
    state: &Arc<MockState>,
    path: &Path,
    dir: &Path,
) {
    assert!(!path.exists(), "failed output file was not removed");
    assert_terminated(state);
    assert_released(counts);
    let _ = std::fs::remove_dir_all(dir);
}

fn normal_behavior() -> MockBehavior {
    MockBehavior {
        submit: SubmitBehavior::Accept,
        output: OutputBehavior::EncodeAcceptedInputs,
        output_kind: OutputKind::Good,
        drain: DrainBehavior::Succeed,
    }
}

#[test]
fn completed_input_texture_is_returned_for_recycling() {
    let Harness {
        mut core,
        counts,
        state,
        path,
        dir,
    } = harness(normal_behavior(), false, 2);
    write_mock_frame(&mut core, &counts).unwrap();
    wait_for_in_flight(&core, 0);

    for _ in 0..1_000 {
        if !core.shared.lock().recycled_inputs.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(core.shared.lock().recycled_inputs.len(), 1);
    assert_eq!(core.take_recycled_textures().len(), 1);
    assert!(core.shared.lock().recycled_inputs.is_empty());

    drop(core);
    assert_terminated(&state);
    assert_released(&counts);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn premature_output_eof_releases_waiting_input_and_resources() {
    let behavior = MockBehavior {
        output: OutputBehavior::EofAfterSubmissions(1),
        ..normal_behavior()
    };
    let Harness {
        mut core,
        counts,
        state,
        path,
        dir,
    } = harness(behavior, false, 1);
    write_mock_frame(&mut core, &counts).unwrap();

    let error = write_mock_frame(&mut core, &counts).unwrap_err();
    assert!(
        format!("{error:#}").contains("EOF before drain was requested"),
        "unexpected error: {error:#}"
    );

    drop(core);
    assert_cleanly_released(&counts, &state, &path, &dir);
}

#[test]
fn persistent_input_full_fails_and_releases_unsubmitted_surface() {
    let behavior = MockBehavior {
        submit: SubmitBehavior::AlwaysInputFull,
        ..normal_behavior()
    };
    let Harness {
        mut core,
        counts,
        state,
        path,
        dir,
    } = harness(behavior, false, 1);

    let error = write_mock_frame(&mut core, &counts).unwrap_err();
    assert!(
        format!("{error:#}").contains("AMF InputFull persisted"),
        "unexpected error: {error:#}"
    );
    assert_eq!(core.in_flight(), 0);

    drop(core);
    assert_cleanly_released(&counts, &state, &path, &dir);
}

fn output_conversion_failure_is_terminal_and_releases_resources(kind: OutputKind, expected: &str) {
    let behavior = MockBehavior {
        output_kind: kind,
        ..normal_behavior()
    };
    let Harness {
        mut core,
        counts,
        state,
        path,
        dir,
    } = harness(behavior, false, 1);
    write_mock_frame(&mut core, &counts).unwrap();
    let output_error = wait_for_output_error(&core);
    assert!(
        output_error.contains(expected),
        "output error {output_error:?} does not contain {expected:?}"
    );

    let error = write_mock_frame(&mut core, &counts).unwrap_err();
    assert!(
        format!("{error:#}").contains("AMF output thread"),
        "unexpected error: {error:#}"
    );

    drop(core);
    assert_cleanly_released(&counts, &state, &path, &dir);
}

#[test]
fn output_cast_failure_is_terminal_and_releases_resources() {
    output_conversion_failure_is_terminal_and_releases_resources(
        OutputKind::CastError,
        "AMF output is not a buffer",
    );
}

#[test]
fn output_null_buffer_is_terminal_and_releases_resources() {
    output_conversion_failure_is_terminal_and_releases_resources(
        OutputKind::NullBuffer,
        "AMF output buffer is not host-visible",
    );
}

#[test]
fn output_write_failure_is_terminal_and_releases_resources() {
    let Harness {
        mut core,
        counts,
        state,
        path,
        dir,
    } = harness(normal_behavior(), true, 1);
    write_mock_frame(&mut core, &counts).unwrap();
    let output_error = wait_for_output_error(&core);
    assert!(
        output_error.contains("injected output write failure"),
        "unexpected output error: {output_error}"
    );

    let error = write_mock_frame(&mut core, &counts).unwrap_err();
    assert!(
        format!("{error:#}").contains("AMF output thread"),
        "unexpected error: {error:#}"
    );

    drop(core);
    assert_cleanly_released(&counts, &state, &path, &dir);
}

#[test]
fn drain_failure_returns_error_and_releases_resources() {
    let behavior = MockBehavior {
        drain: DrainBehavior::Fail(AMFError::Fail),
        ..normal_behavior()
    };
    let Harness {
        mut core,
        counts,
        state,
        path,
        dir,
    } = harness(behavior, false, 1);
    write_mock_frame(&mut core, &counts).unwrap();
    wait_for_in_flight(&core, 0);

    let error = match core.finalize() {
        Ok(_) => panic!("drain failure unexpectedly finalized"),
        Err(error) => error,
    };
    assert!(
        format!("{error:#}").contains("AMF Drain"),
        "unexpected error: {error:#}"
    );
    assert_cleanly_released(&counts, &state, &path, &dir);
}

#[test]
fn dropping_before_finalize_cancels_without_leaking_resources() {
    let Harness {
        mut core,
        counts,
        state,
        path,
        dir,
    } = harness(normal_behavior(), false, 2);
    write_mock_frame(&mut core, &counts).unwrap();
    write_mock_frame(&mut core, &counts).unwrap();

    drop(core);
    assert_cleanly_released(&counts, &state, &path, &dir);
}
