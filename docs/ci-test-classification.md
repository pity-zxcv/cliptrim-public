# CI の試験分類と skip 方針（2026-11-28）

GitHub Actions の `windows-latest` で `powershell -File tools/rust-check.ps1` を回せるように、実行に外部環境が要る試験を分類した。**ワークフローは手動実行のみ**（`workflow_dispatch`、Actions タブの Run workflow）で、push・PR では走らない。正の確認は手元の `tools/rust-check.ps1`（GPU・実素材を含む）とし、CI は必要なときだけ回す（2026-11-28 利用者の決定。非公開リポジトリの Windows ランナーは無料枠を 2 倍で消費するため）。`#[ignore]` は使わず、`CLIPTRIM_CI=1` のときだけ各試験の先頭で実行時判定して早期 return する。Rust の標準 test harness には skip 状態が無いため、skip した試験は合格件数に含まれる。理由は stderr に `SKIP: ...` として出し、CI モードの rust-check は `cargo test --workspace -- --nocapture` で潰れないように表示する。

手元ではこれまでどおり `CLIPTRIM_CI` を付けずに `powershell -File tools/rust-check.ps1` を実行すれば全部の試験が走る。`CLIPTRIM_MEDIA_TESTS=1` を付ける実素材・メディア結合試験の扱いも変えない。ただし `CLIPTRIM_CI=1` では `CLIPTRIM_MEDIA_TESTS=1` が同時に付いていても実素材・ffmpeg 系は走らない。

## 分類

- **GPU**: D3D11 / Media Foundation のハードウェアエンコード・デコードが要る
- **AMF**: AMD AMF 固有。GPU 分類の一部だが、ランナー差が大きいので別表記にする
- **REAL**: `D:\obs` の実素材（既定。`CLIPTRIM_MEDIA_SAMPLE` / `CLIPTRIM_REAL_SOURCE` で差し替え可能）が要る
- **FFMPEG**: ffmpeg / ffprobe 実行ファイル、または ffmpeg+libx265 で作る合成素材が要る
- **MPV**: mpv 実行ファイルが要る
- **DOTNET**: 正解側の C# 版 `ClipTrim.Cli` と .NET 10 が要る差分試験
- **PURE**: 上記なし。CI でも実行する

## GitHub Actions の方針

`.github/workflows/rust-check.yml` は windows-latest で動かす。Rust の版は `rust-toolchain.toml` の `toolchain.channel` を読んで rustup で入れ、rustfmt と clippy を付ける。`Swatinem/rust-cache` で Cargo のキャッシュを復元し、`CLIPTRIM_CI=1` を付けて `powershell -File tools/rust-check.ps1` を実行する。CI モードでは共有 target のロックと checkout 同期を通さず、`CARGO_TARGET_DIR` を設定しないので Cargo はワークスペースの `target/` を使う。

ffmpeg・mpv・.NET は CI へ導入しない。したがって FFMPEG / REAL / MPV / DOTNET / GPU / AMF の試験は理由を出して skip する。C# 版差分試験は Rust 版の独立した確認という CI の目的から外れるため、windows-latest へ .NET 10 を入れて C# 版をビルドするのではなく **CI では skip** と決めた。手元ではこれまでどおり C# 版があれば差分試験が走る。

windows-latest には Visual Studio / MSVC / Windows SDK が入っており、`rc.exe` は `tools/rust-check.ps1` の `Resolve-WindowsResourceCompiler` が Windows Kits から解決する。追加の VC ランタイムや SDK 導入は不要と判断した。

## 実行時 skip の置き場所

- `crates/cliptrim-media/tests/common/mod.rs` / `crates/cliptrim-pipeline/tests/common/mod.rs`: `ci_mode()`・`skip_ci(reason)`。`media_tests_enabled()` は CI では理由を出して false を返す
- `crates/hl-render/tests/ci_skip/mod.rs`・`crates/hl-analysis/tests/ci_skip/mod.rs`・`crates/hl-mcp/tests/ci_skip/mod.rs`: GPU / AMF の判定
- `crates/cliptrim-cli/tests/ci_skip/mod.rs`: ffmpeg と .NET 差分試験の判定

## GPU / AMF が要る試験

### `crates/hl-render/tests/render_amf.rs` — AMF+FFMPEG
CI で skip:
  - `auto_amf_h264_output_has_valid_timing_color_and_audio`
  - `auto_and_explicit_amf_complete_without_ffmpeg_on_path`
  - `auto_encoder_falls_back_to_mf_when_amf_initialization_fails`

### `crates/hl-render/tests/render_audio.rs` — GPU
CI で skip:
  - `ranged_decode_matches_full_decode_at_nonzero_offset`
  - `audio_keep_writes_aac_and_av_span_error_is_below_one_frame`
  - `non_unit_speed_game_audio_is_silent`
  - `music_track_is_mixed_and_ducked`
  - `music_track_duration_trims_the_effective_end`

### `crates/hl-render/tests/render_color_hevc.rs` — GPU
CI で skip:
  - `hevc_hardware_output_is_main_8bit_bt709_limited_and_rate_controlled`
  - `h264_output_carries_the_same_bt709_limited_color_tag`

### `crates/hl-render/tests/render_effects.rs` — GPU
CI で skip:
  - `windowed_impact_punch_transforms_the_composited_frame`
  - `gpu_lut_intensity_zero_is_bypass_and_one_applies`

### `crates/hl-render/tests/render_hdr.rs` — GPU
CI で skip:
  - `hevc_main10_pq_output_is_tagged_and_p010_input_tone_maps_to_sdr`

### `crates/hl-render/tests/render_parallel.rs` — GPU+FFMPEG
CI で skip:
  - `parallel_encode_concatenates_all_frames_in_order_and_keeps_audio_continuous`

### `crates/hl-render/tests/render_pipeline.rs` — GPU
CI で skip:
  - `nearest_speed_half_and_double_have_expected_frames_and_source_indices`
  - `piecewise_linear_timemap_has_theoretical_length`
  - `trim_and_multi_source_concatenate_in_order`

### `crates/hl-render/tests/render_preview.rs` — GPU
CI で skip:
  - `preview_applies_clip_and_project_luts`
  - `preview_applies_impact_transform`
  - `playback_preview_sequences_frames_and_applies_luts`
  - `playback_preview_full_quality_matches_still_preview`

### `crates/hl-render/tests/render_smart.rs` — GPU+FFMPEG
`explicit_amf_encoder_keeps_smart_reencode_pieces_on_mf` はさらに AMF 固有。
CI で skip:
  - `smart_render_copies_keyframe_aligned_unprocessed_clips_byte_for_byte`
  - `smart_render_full_range_copy_preserves_audio_packets_byte_for_byte`
  - `smart_render_mixes_compatible_copy_and_reencoded_segments`
  - `explicit_amf_encoder_keeps_smart_reencode_pieces_on_mf`
  - `fps_mismatched_240fps_material_is_correctly_not_copied`
  - `mixed_render_uses_multiple_sample_descriptions_when_reencoded_sps_pps_differ`
  - `smart_render_gop_bridge_copies_open_gop_bframe_h264_packets`
  - `smart_render_gop_bridge_copies_open_gop_bframe_hevc_packets`
  - `smart_render_gop_bridge_reencodes_only_partial_edge_gops`
  - `smart_render_gop_bridge_keeps_continuous_aac_audio`
  - `smart_render_gop_bridge_supports_hevc_packets`
  - `smart_render_gop_bridge_supports_mf_software_h264`

### `crates/hl-render/tests/render_typed_paths.rs` — GPU
CI で skip:
  - `typed_and_file_entries_resolve_the_same_relative_video_audio_and_lut`

### `crates/hl-render/tests/render_windowed.rs` — GPU
CI で skip:
  - `windowed_equal_average_matches_transformed_source_mean`
  - `windowed_65_taps_render_and_match_source_mean`

### `crates/hl-render/tests/packetmux.rs` — GPU+FFMPEG
CI で skip:
  - `whole_file_packet_copy_preserves_every_video_and_audio_packet_byte_for_byte`
  - `concatenating_two_whole_files_preserves_per_segment_payloads`
  - `non_keyframe_segment_start_is_rejected`

### `crates/hl-analysis/tests/synthetic_video.rs` — GPU
CI で skip:
  - `synthetic_scene_change_video_is_detected`
  - `synthetic_roi_rectangle_is_detected`

### `crates/hl-mcp/tests/mcp_stdio.rs` — GPU
CI で skip:
  - `stdio_server_runs_required_tool_flow`
  - `proxy_segment_rebases_media_paths_and_preserves_existing_artifacts`

## cliptrim-media の外部依存試験

### `crates/cliptrim-media/tests/index_contract.rs` — FFMPEG
CI で skip:
  - `index_csvとjsonと並行取得が同じ索引になる`
  - `index_進捗は単調に増え最後は総量へ近づく`
  - `index_ディスクキャッシュは同一内容で再利用し更新されたら作り直す`
  - `probe_ディスクキャッシュから同じ解析結果と適格性になる`
同じファイルで CI でも実行:
  - `indexer_既定はcsvでjson経路と並行分割を切り替えられる`
  - `csv_reader_列数が想定と違えば例外にする`
  - `csv_reader_正しい行をパケットへ変換する`
  - `csv_reader_side_dataの追加列を読み飛ばす`
  - `csv_reader_引用符の中のカンマと改行で列が壊れない`

### `crates/cliptrim-media/tests/locator.rs` — FFMPEG+MPV
CI で skip:
  - `find_executable_この環境のffmpegとffprobeとmpvを見つける`
  - `resolve_バージョン文字列まで取得する`
同じファイルで CI でも実行:
  - `parse_version_先頭行からバージョンだけを取り出す`
  - `parse_version_改行以降は見ない`
  - `resolve_存在しないツールは日本語メッセージで例外`

### `crates/cliptrim-media/tests/long_path.rs` — FFMPEG
CI で skip:
  - `長い日本語パスでも実体識別とprobeと索引が取れる`
  - `入力が消えたパスはprobeと索引で入力エラーになる`
同じファイルで CI でも実行:
  - `消えた入力の実体識別は例外ではなくnoneを返す`
  - `消えた入力の実体識別は読み取り系で入力エラーになる`

### `crates/cliptrim-media/tests/native_mp4.rs` — FFMPEG（`native_probeは実素材でもffprobeと同じ適格性になる` は REAL+FFMPEG）
CI で skip:
  - `codec_configのhandler種別が伝わる`
  - `sample_tableの壊れたサンプル数はfail_closed`
  - `sample_tableの正常なファイルは読める`
  - `native_probeはffprobeと同じ構造の結果を返す`
  - `native_indexerはffprobeと同じ索引を作る`
  - `native_probeは実素材でもffprobeと同じ適格性になる`
  - `elstは受理できる形だけシフトとして返す`

### `crates/cliptrim-media/tests/document.rs` — FFMPEG（実素材または合成素材）
CI で skip:
  - `probe_実素材でdocumentが読める`
同じファイルで CI でも実行:
  - `parse_実素材と同じ形を読める`
  - `parse_time_base_不正な値は例外`
  - `parse_rational_フレームレート表記を数値にする`
  - `compute_movie_time_base_映像と音声の最小公倍数を採る`
  - `compute_codec_config_hash_同じ入力から同じ値を返す`
  - `map_stream_映像と音声をcoreの型へ移す`

### `crates/cliptrim-media/tests/real_media_tests.rs` — REAL+FFMPEG
CI で skip:
  - `サムネイル_キーフレーム境界で1枚取れる`
  - `サムネイル_キーフレームでない要求は実際のptsを返す`
  - `サムネイル_存在しないファイルはinputエラー`
  - `波形_200と1000バケットで0から1のピーク`
  - `波形_ffmpeg経路とsymphonia経路の数値が近い`
  - `バッチ_空の要求は空`
  - `バッチ_存在しないファイルはinputエラー`
  - `バッチ_実素材で複数位置をまとめて取る`
  - `ffmpegを解決できる`
同じファイルで CI でも実行:
  - `ツールが見つからないときのエラーメッセージ`

### `crates/cliptrim-media/tests/real_media_tests.rs` — REAL+MPV
CI で skip:
  - `mpv_読み込みと再生位置とシーク`
  - `mpv_フレーム送りと速度`
  - `mpv_音量と消音`
  - `mpv_診断情報を取れる`
  - `mpv_接続が切れたら自動復旧する`
  - `mpv_プロセス停止からの自動復旧は2回目で止まる`
  - `mpv_応答しないプロセスへの書き込みは期限切れになる`

### `crates/cliptrim-media/tests/mf_thumbnail_tests.rs` — GPU+REAL / GPU+FFMPEG
`native_keyframe_thumbnails_are_valid` は実素材、`native_keyframe_thumbnails_support_10bit` は ffmpeg 生成の 10-bit 素材と MF が要る。
CI で skip:
  - `native_keyframe_thumbnails_are_valid`
  - `native_keyframe_thumbnails_support_10bit`

### `crates/cliptrim-media/tests/mf_ffmpeg_diff_tests.rs` — GPU+REAL+FFMPEG
CI で skip:
  - `mf_output_matches_ffmpeg`
  - `mf_output_unscaled_color_only`

### `crates/cliptrim-media/tests/aac_bench_tests.rs` — REAL
CI で skip:
  - `aac_decode_speed`
  - `aac_decode_breakdown`
  - `aac_fast_decode_matches_and_is_faster`

### `crates/cliptrim-media/src/imaging/keyframe_bench.rs` — REAL

CI で skip:
  - `measure_keyframe_decode_cost`

## cliptrim-pipeline の外部依存試験

### `crates/cliptrim-pipeline/tests/export_contract_tests.rs` — FFMPEG（合成素材）
CI で skip:
  - `synthetic_with_audio_exports_and_passes_standard_verification`
  - `synthetic_no_audio_exports_and_passes_verification`
  - `multiple_ranges_are_saved_serially_with_unique_names`
  - `verifier_detects_corrupted_payload`
  - `pre_cancelled_token_leaves_no_committed_output`
  - `source_fingerprint_mismatch_fails_without_writing_output`

### `crates/cliptrim-pipeline/tests/export_contract_tests.rs` — REAL+FFMPEG
CI で skip:
  - `real_material_10_20_to_20_10_passes_standard_verification`

### `crates/cliptrim-pipeline/tests/output_packets_tests.rs` — REAL+FFMPEG
CI で skip:
  - `native_output_reading_matches_ffprobe_on_ffmpeg_written_file`
  - `native_output_reading_matches_ffprobe_on_native_written_file`

### `crates/cliptrim-pipeline/tests/native_mux_tests.rs` — REAL+FFMPEG
CI で skip:
  - `native_mux_written_output_passes_standard_verification`
  - `exporter_native_mode_writes_without_ffmpeg_fallback`

### `crates/cliptrim-pipeline/tests/hevc_decode_tests.rs` — REAL+FFMPEG
`bench_parallel_decode_configs` は元々 `#[ignore]` の手動ベンチでもある。
CI で skip:
  - `hevc_full_decode_matches_expected_frame_count`
  - `hevc_parallel_decode_matches_serial_and_is_faster`
  - `bench_parallel_decode_configs`

### `crates/cliptrim-pipeline/tests/audio_feature_parity_tests.rs` — REAL+FFMPEG
CI で skip:
  - `compare_ffmpeg_and_symphonia_audio_features`

### `crates/cliptrim-pipeline/tests/export_failure_recovery_tests.rs` — FFMPEG
CI で skip:
  - `save_blocked_output_directory_returns_io_error_without_output`
  - `save_disk_full_at_begin_returns_io_error_without_output`
  - `save_disk_full_at_commit_returns_io_error_and_cleans_partial`
  - `save_failure_after_receipt_write_keeps_source_undeletable`
  - `save_write_target_becomes_unreadable_fails_without_committed_output`
  - `save_source_disappears_before_write_fails_all_clips`
  - `save_source_replaced_before_write_fails_all_clips`
  - `save_after_crash_with_partial_and_journal_recovers_and_succeeds`
  - `save_long_japanese_path_exports_verifies_and_records_receipt`
  - `removal_after_failed_strong_verification_is_refused`
同じファイルで CI でも実行:
  - `crash_between_receipt_and_rename_removal_stays_refused`
  - `removal_when_source_replaced_with_different_file_refuses`
  - `removal_when_source_missing_refuses_without_marking_success`

### `crates/cliptrim-pipeline/tests/verification_and_removal_tests.rs` — FFMPEG
CI で skip:
  - `mp4_sample_table_matches_ffprobe_packet_list`
  - `strong_verification_counts_decoded_frames`
  - `strong_verification_detects_corrupted_output`
  - `source_removal_deletes_source_after_strong_verification`
  - `source_removal_refuses_when_source_fingerprint_changed`
  - `source_removal_refuses_without_strong_receipt`
  - `source_removal_refuses_when_output_changed`
  - `source_removal_refuses_output_that_can_still_be_changed`
  - `source_removal_refuses_when_output_missing`
  - `source_removal_refuses_when_source_and_output_are_same_file`
  - `audio_priming_no_audio_source_uses_normal_path`
  - `audio_priming_synthetic_source_succeeds_or_falls_back`
  - `sample_table_fast_path_is_not_used_when_edit_list_changes_presentation`

### `crates/cliptrim-pipeline/tests/verification_and_removal_tests.rs` — REAL+FFMPEG
CI で skip:
  - `mp4_sample_table_matches_real_material`
  - `standard_verification_uses_sample_table_fast_path`
  - `audio_priming_real_material_retains_previous_access_unit`
  - `audio_priming_plan_expects_priming_but_output_lacks_it_fails_verification`

## cliptrim-cli / cliptrim-app の外部依存試験

### `crates/cliptrim-cli/tests/differential.rs` — DOTNET+FFMPEG
CI で skip:
  - `probe_合成素材でcsと一致`
  - `index_合成素材でcsと一致`
  - `probe_index_長い日本語・絵文字パスでcsと一致`
  - `export_verify_fixture_report_matches`

### `crates/cliptrim-cli/tests/differential.rs` — DOTNET+REAL+FFMPEG
CI で skip:
  - `probe_index_実素材でcsと一致`
  - `export_verify_real_sample_report_matches`

### `crates/cliptrim-cli/tests/differential.rs` — DOTNET
CI で skip:
  - `usage_error_引数不正は同じ終了コード`

### `crates/cliptrim-cli/tests/learn_differential.rs` — DOTNET
CI で skip:
  - `learn_status_同じ学習データでcsと一致`
  - `learn_eval_同じ学習データでcsと一致`
  - `learn_train_同じ学習データでcsと一致`

### `crates/cliptrim-cli/tests/learn_differential.rs` — DOTNET+FFMPEG
CI で skip:
  - `learn_suggest_学習済みモデルでcsと一致`

### `crates/cliptrim-cli/tests/cli_learn_train_tests.rs` — FFMPEG
CI で skip:
  - `保存したモデルをlearn_suggestが採用中モデルとして読む`
同じファイルで CI でも実行:
  - `学習例が足りないときはfail_openでready_falseを返す`
  - `学習して採用モデルを保存しlearn_statusからも見える`
  - `現行より悪いモデルは据え置きでforceなら保存する`

### `crates/cliptrim-app/tests/real_backend.rs` — FFMPEG
CI で skip:
  - `full_flow_on_synthetic_recordings`
  - `resaving_one_range_as_two_ranges_excludes_learning_after_restart`
同じファイルで CI でも実行:
  - `rejects_unconfirmed_export_and_unrecorded_delete`
  - `export_rejects_recording_replaced_after_confirmation`
  - `emits_wake_the_screen`

## CI でも実行する PURE 側

上に挙げていない試験は CI でも実行する。特に次は文字列中に `D:\obs` や ffmpeg という語が残っていても外部ファイル・外部プロセスへは行かない。

- `cliptrim-core` / `cliptrim-learn` / `cliptrim-storage` / `hl-app` / `hl-editlist` の試験: `D:\obs` は合成 fixture のパス文字列として使うだけ
- `cliptrim-media/tests/unit_tests.rs`・`eligibility.rs`・`ipc_timeout_tests.rs`・`recording_folder.rs`: テキスト解析・偽パイプ・パス処理。`unit_tests.rs` の ffmpeg/ffprobe はバージョン文字列の fixture
- `cliptrim-pipeline/tests/plan_file.rs`・`receipt_verification_tests.rs`・`verified_source_removal_tests.rs`: 合成ファイルとメモリ内サービスのみ
- `hl-render/src` の単体試験と `pipeline/amf_tests.rs`: AMF 本体ではなく mock の試験。GPU は要らない
- `cliptrim-app/src` の単体試験: fake / mock / 合成ファイル中心。`real_backend.rs` の上記 2 件だけが ffmpeg 依存

## ローカル実行との違い

| 環境 | 実行されるもの |
|---|---|
| 手元 `powershell -File tools/rust-check.ps1` | PURE + FFMPEG + GPU + AMF。`CLIPTRIM_MEDIA_TESTS=1` を付けた場合は REAL / MPV も。C# 版があれば DOTNET 差分も |
| CI `CLIPTRIM_CI=1` | PURE のみ。GPU / AMF / REAL / FFMPEG / MPV / DOTNET は `SKIP: ...` を出して早期 return |
