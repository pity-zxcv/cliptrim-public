# WinUI 3版 詳細技術仕様 v1.1

2026-11-10 / 設計文書。アプリは未実装。既存録画の解析・短いGPUデコード試験以外の実機合格は未取得。

## 1. 決定と未検証事項

| 項目 | 決定/扱い |
| --- | --- |
| UI | WinUI 3、C#、.NET 10 LTS、Windows x64 |
| データ保存 | 再圧縮なし。映像・AACパケットと元の時間関係を維持 |
| 出力 | 各範囲に1つのMP4。初版に結合・スマートカットは含めない |
| プレイヤー | mpvのD3D11VAを第一候補。別プロセスで障害を分離 |
| ホスト | Win32 shell＋WinUI 3 XAML Island＋動画用の子HWND。結合試作に合格して確定 |
| 保存worker | まずFFmpeg CLIを契約試験。AAC先行データ・時刻制御が不足すれば独立libavformat remux workerを採用 |
| SDKバージョン | Stableだけを使用し、技術試作のrestore結果と公式リリースノートを照合して厳密にlock。Preview/Experimentalは採用しない |
| 配布 | x64 self-containedのフォルダー/ZIP。単一EXE化・ストア配布は初版の必須条件にしない |

UIの採用と、動画をWinUIへどのように接続するかは別の判断。WinUIの採用を撤回することなく、再生のホスト部分だけ変更できる構造にする。

## 2. Windows・再生の統合

第一候補のHWND構造:

```text
ClipTrim.Desktop.exe: C# Win32トップレベルウィンドウ
├─ DesktopWindowXamlSourceのbridge HWND
│  └─ WinUI 3画面（動画領域の位置を示すplaceholderを含む）
└─ アプリ所有のVideoHost HWND（placeholderの矩形だけ）
   └─ mpv.exe所有の子HWND
```

ホストはUIレイアウトを描かず、Win32のウィンドウ管理・DPI・フォーカス・ライフサイクルを仲介する。WPFやWinFormsは採用しない。

MicrosoftはWin32ホストのXAML Islandsを公開APIとして提供している。mpvはHWNDへの子ウィンドウ出力を提供している。ただし、この組み合わせが本PCで動くことは未確認であり、最初の試作対象とする。標準WinUI Windowの内部bridgeを探索して改変する方式には依存しない。

### 初期化と終了

- Per-Monitor V2 DPI awarenessをウィンドウ作成前に設定する。
- STAのUIスレッドにWindows App SDK runtime、DispatcherQueue、XAML Application、metadata provider、XamlControlsResources、WindowsXamlManagerを適切な順序で初期化する。
- 同じUIスレッド上でDesktopWindowXamlSourceを作成し、必要なメッセージ前処理とフォーカス移動を接続する。
- 終了時はIPCを閉じ、mpvとworkerの終了を確認し、動画HWND→XAML Island→XAML環境→dispatcher→ホストの順で資源を閉じる。
- 子プロセスはWindows Job Objectで管理し、親終了後に取り残さない。既存の第三者プロセスを終了対象にしない。

### サイズ・DPI・重なり

- placeholderの最終レイアウトをshell client座標へ変換し、`XamlRoot.RasterizationScale`を使って物理ピクセルへ変換する。
- リサイズ・レイアウト確定・分割位置変更・DPI変更・モニター移動時に更新する。端点をそれぞれ丸め、幅/高さの累積丸めを避ける。
- VideoHostをXAMLの兄弟として動画矩形内だけに表示する。デスクトップ最前面ウィンドウにはしない。
- プレビュー領域をスクロール領域や回転/拡大transformの中へ入れない。
- XAMLのopacity・clip・ダイアログの暗転が動画HWNDにも自動適用されるとは扱わない。
- アプリ独自の確認・結果・エラーはダイアログにせず、動画領域外のXAML（右パネル・通知帯）に表示する（ui-spec §0）。動画を隠す必要があるのはOSのファイル/フォルダー選択だけにする。
- それらのダイアログを開く際は直前の再生状態を保存して一時停止し、VideoHostを隠す。閉じた後に位置・サイズを更新して表示を戻し、適切な場合だけ再生を再開する。
- 「設定」などのポップアップも動画領域へ重ならない配置にする。最大化、最小化復帰、スナップ配置を試験する。

### mpvの起動と入力

起動候補（採用バイナリーのoption一覧で確認して固定する）:

```text
--no-config --idle=yes --pause=yes --osc=no --input-default-bindings=no
--wid=<VideoHostのHWNDをunsigned 32-bit値として渡す>
--vo=gpu --gpu-api=d3d11 --gpu-context=d3d11
--d3d11-output-mode=window --hwdec=d3d11va
--d3d11-adapter=AMD Radeon RX 9070 XT
--input-ipc-server=<この起動専用の名前付きパイプ>
```

C#側のHWND型はポインターサイズを維持する。`--wid`にトップレベルウィンドウを渡さない。`--d3d11-output-mode=composition`のswap-chainポインターは別プロセスのWinUIへ渡せないため、この方式と混ぜない。初期試作ではdocumentedなwindowモードを検証し、必要なら同一プロセスのlibmpv統合を第二候補として再設計する。

アプリが再生キーを受け持つ。mpvの標準bindingを無効にするだけではフォーカス問題は解決しない。VideoHostクリック後、Tab移動、Alt+Tab復帰、テキスト入力中それぞれの入力先を検証する。XAML IslandのNavigateFocus/TakeFocusRequestedを実装する。

JSON IPCは1接続の非同期read loopと要求IDで応答を対応させる。request timeoutは初期提案2秒、起動待ちは10秒。遅い要求をUIスレッドで待たない。終了した要求・別ファイル世代の遅延応答は破棄する。

シーク要求は世代番号を持たせ、ドラッグ中は最大30回/秒にまとめ、最後の要求を正確に適用する。コマ送りの表示PTSはパケット索引と照合し、音声基準の再生時計だけから映像フレーム番号を推定しない。

RX 9070 XTの選択は名前だけでなく実際のデバイスと`hwdec-current`で確認する。プレビュー表示は必要な解像度へGPUで縮小してよいが、保存映像の解像度には影響させない。補間・フレーム生成・ノイズ除去・自動画質補正は初期状態で無効。

## 3. コードとプロセスの境界

提案するsolution構成:

```text
src/
  ClipTrim.Desktop/          Win32 shell、起動、DI、プロセス管理
  ClipTrim.WinUI/            XAML、ViewModel、UIの状態とコマンド
  ClipTrim.Core/             境界、有理数時刻、範囲、ExportPlan
  ClipTrim.Media/            probe、索引、mpv IPC、検証
  ClipTrim.Storage/          セッション、キャッシュ、空き容量、commit
  ClipTrim.Remux/            CLIで契約を満たせない場合だけ追加するnative worker
tests/
  ClipTrim.Core.Tests/       境界計算、時刻、状態遷移
  ClipTrim.IntegrationTests/ 実ファイル/小さい専用素材による保存契約
```

CoreはWinUI、mpv、FFmpeg、ファイルパスに依存しない。process adapterは`ProbeAsync`、`BuildIndexAsync`、`ExportAsync`、`VerifyAsync`の同じ契約を持つ。CLIからnative workerへの変更をUIへ波及させない。

FFmpeg/ffprobe/mpvはアプリが同梱する既知バージョンを優先する。PATHの別バージョンへ無断で切り替えない。起動引数はArgumentListで渡し、シェルを通さない。progressは構造化出力を使い、stderrの文章だけで成功と判定しない。

サムネイルは2種類に分ける。タイムラインのホバー・サムネイル帯は安全境界（本素材では172個のIDR）だけを単独復号して縮小画像をキャッシュする。一覧の「最後に残るフレーム」は終了境界直前のGOPを復号して1枚だけ作り、境界が変わったクリップから順に更新する。どちらも再生用mpvとは別の低優先度workerで作り、mpvのシークで代用しない。

削除前の強検証は保存成功直後に自動で開始してよい（ui-spec §7）。再生中は一時停止し、録画の切り替え後も同じreceiptに対して継続する。結果は検証時点のsource/output identityに結び付け、削除の最終操作時に§9の再確認を行う。

CPU優先度はprobe・サムネイル・検証をBelowNormalとし、GPUの動画エンジン負荷とは別管理する。サムネイル/波形の同時処理は1、保存は1、全復号検証は1に制限する。プレビュー再生中は補助画像生成を止める。保存と検証の同時再生性能はP0で測定してスケジューリングを調整する。

## 4. データ契約

| 型 | 主な内容 |
| --- | --- |
| SourceIdentity | 正規パス、volume/file ID、byte size、mtime、取得時刻、完全SHA-256指紋 |
| StreamDescriptor | source stream index、codec、time_base、codec config hash、映像/音声の仕様 |
| PacketEntry | stream内ordinal、PTS、DTS、duration、file offset、size、flags、安全境界の根拠 |
| CutRange | range ID、名前、requested in/out、effective in/out、選択トラック |
| ExportPlan | source identity、index version、編集revision、出力先と一意な名前、各トラックの期待sample列 |
| VerificationReport | payload照合、時刻/設定検査、境界/全復号結果、使用ツールと版、完了時刻 |
| OutputReceipt | 出力file ID、全ファイルSHA-256、size、固定plan ID、検証報告 |

PTS/DTS/durationは`Int64`、time_baseは整数の分子/分母。比較と変換でoverflowを検出し、必要な中間演算はBigIntegerを使う。浮動小数点は画面描画と近似時間表示に限定する。永続化する64bit整数はJSON文字列とし、JavaScriptなどを経由しても精度を落とさない。

動画の終端は最後の提示フレームの`PTS + duration`から決める。丸められたコンテナーのdurationを境界の正本にしない。音声のほうが少し短い/長い場合も、それぞれの終端を保持する。

## 5. 入力適格性と索引

初版の受け入れ対象は、実録画で確認したMP4 / HEVC Main 8bit 4:2:0 / IDRベース / AAC-LC。無音または複数AACも試験する。入力拡張子だけで受け入れない。

全体を通して、DTSの順序、PTS/DTS関係、各フレームの時間、codec configの変化、欠損や不連続を確認する。`has_b_frames=0`だけで制限を満たすとは判定しない。

安全境界はKフラグとコーデックのランダムアクセス構造を確認する。実録画では172個の全境界にNAL type20とVPS/SPS/PPSがある。CRA、open GOP、Bフレーム、HDR/10bit、VFR、MKVなどは専用契約試験が通った形式から追加する。非対応ファイルを黙って再エンコードしない。

索引はストリーミングで構築し、全JSONを巨大な文字列としてUIメモリーへ保持しない。最初の適格性確認時は全体を検査し、同一内容と分かる場合にだけ索引を再利用する。キャッシュ上限は256 MiB、編集状態・保存結果の記録は削除可能キャッシュと別に管理する。

## 6. カットと時刻の契約

安全な境界集合をK、希望境界をRin/Routとする。

```text
Sin  = max { k in K | k <= Rin }
Sout = min { k in K or videoEOF | k >= Rout }
出力映像 = Sin <= source PTS < Sout の提示フレーム
出力提示時刻 = 元の提示時刻 - Sin   （全トラック共通）
```

安全境界と一致した希望位置は、その境界を維持する。各トラックの先頭パケットを独立に0へ移さない。パケットdurationとcomposition offsetを維持する。必要な音声先行パケットの負時刻は、MP4の編集情報で提示範囲から除外する。

**保存計画は安全境界の外を含まない。** 開始・終了が安全境界（または映像先頭・映像終端）の上にない範囲は、保存計画に入れない（fail-closed）。したがって、画面に表示した範囲＝保存される範囲が計画の段階で保証される。保存計画の区間（`VideoInPts` / `VideoOutPtsExclusive`）は宣言値ではなく、**実際に保存する連続パケット列の端点**にする。完全に重複した範囲も保存計画に入れない（`ExportableClipSelector` が判定を一か所に集約し、容量見積もりと保存前検査と同じ規則を使う）。

**提案から作ったクリップは、プレビュー確認が済むまで保存計画に入れない。** クリップは由来（手動 / 提案）と確認状態（不要 / 未確認 / 承認済み）を持ち、未確認が1件でもあれば保存全体を止める（除外して残りを保存する、ではない）。境界を動かす編集をすると未確認へ戻り、再びプレビューを最後まで流すまで承認できない。この規則はUIのボタン制御だけでなく `ExportableClipSelector.BlockingIssues` でも止める（画面を迂回した保存経路を作らない。learning-plan I2）。

time_baseの分子が1でない場合（例 `1001/30000`）もある。映像tickと音声tickの比較は交差乗算に**分子も含める**（`audioPts × audioTB.Numerator × videoTB.Denominator` ⟷ `videoPts × videoTB.Numerator × audioTB.Denominator`）。分子を落とすと音声の選択区間が別物になる。

今回の実録画は映像time_base=1/15360、1フレーム64 tick、安全境界間隔16000 tick。希望10.20〜20.10秒のfixtureは:

```text
Sin  = 144000 / 15360 = 9.375秒
Sout = 320000 / 15360 = 20.833333...秒
映像フレーム数 = (320000 - 144000) / 64 = 2750
映像長 = 2750 / 240秒
```

CLIへ小数時刻を渡す際に`20.833333`のような下方向丸めで隣のGOPへ入る危険を試験する。`-ss`と`-t`の指定は実行手段であり、正確さの正本は期待sample列。開始と終了が一致しただけで途中の欠落・複製を見逃さない。

映像timescaleは元の15360、音声は48000を保持する。本素材ではmovie timescale=384000なら両方のtickを正確に表現できるため候補とする。これもMP4再生互換性と編集情報の検証後に採用する。

`hev1`を初期状態で保持し、`hvc1`へ互換性名目で自動変更しない。hvcC、AAC AudioSpecificConfig、色情報、pixel aspect、rotation、言語・トラック設定を検査する。管理情報の正規化がある場合も意味が保持されたことを確認する。

## 7. AACの保持・再生契約

AAC-LCの復号には前パケットの状態が関係する。圧縮パケットが同じでも、単に先頭を切るだけで元動画と同じ立ち上がりを保証できるとは扱わない。

初版の方針:

1. 映像区間と重なる完全なAAC access unitを保持する。
2. 可能ならその前のAAC-LC access unitを1つ、復号準備用として保持する。
3. 元のトラックの時刻差を保ち、先行部分が再生されないMP4の編集情報・roll情報を確認する。
4. 終了に重なる最後のaccess unitは完全に保持する。追加末尾は通常1024サンプル未満、48kHzでは21.333...ms未満を許容する。
5. 元からのtrack gap、priming、paddingを尊重し、録画全体のencoder delayをクリップごとに付け直さない。

映像の時間とMP4全体の時間が音声末尾分だけ違う可能性がある。UIの範囲は映像時刻で表示する。サンプル単位で映像と音声の末尾を揃える機能は初版の保証に含めない。

CLIの`-use_editlist 1`だけで契約を満たしたと判断しない。`-copyts -start_at_zero`も選択区間の原点設定と同じ意味ではない。`avoid_negative_ts`による共通shiftと、望む提示原点も区別する。音声・映像を別々に切ってから単に連結する実装にはしない。

技術試作でこの契約に合わない場合は、libavformat remux workerでsample選択と時刻を制御する。画質設定を追加して再エンコードに逃がさない。契約自体の変更が必要なら、ユーザーに影響する挙動を示して設計を更新する。

## 8. 保存のトランザクション

1. 範囲とrevisionを固定し、sourceの読み取りlockを取得する。進行中録画・変更されるファイルは開始しない。
2. sourceの完全SHA-256指紋と期待sample列を確定する。既存の索引と異なれば中止する。
3. 同一ボリュームの出力を合算し、必要容量を検査する。見積もりはsample bytes＋max(2%, 4 MiB/clip)の管理情報余裕、さらにmax(256 MiB, 合計の5%)の作業余裕を初期値とする。絶対保証ではないため書き込み中も失敗を処理する。
4. 宛先に排他的に作った一意な一時ファイルへ直書きする。中間のフル動画や結合用コピーを作らない。
5. 正常終了だけで成功にせず、全パケット照合・時刻・設定・境界復号を検証する。
6. 出力をFlushFileBuffersし、**完了receiptを先に記録してから**、上書きしないrenameで正式名へ変更する。
   renameとreceiptの記録の間でプロセスが落ちても「出力があるのにreceiptが無い」状態にならないようにする
   （receiptが無いと出力の検証証拠が失われ、元動画を削除できなくなる）。
   正式名が衝突して変わる場合は、receiptも同じ名前で記録し直す。
   記録に失敗した場合はrenameせず、partialを消して保存を失敗扱いにする（fail-closed）。
7. 次のクリップを処理する。元動画は全処理中保持する。

outputの全ファイルSHA-256は改変検出に使い、sourceとの同一性には使わない。source/outputの同一性はトラック別の`(sample ordinal, size, SHA-256)`列と時刻を照合する。トラック間のinterleave順序は変わってよい。

MP4 demux時のedit list適用によって先行sampleが隠れる場合がある。保存sampleの検証と提示内容の検証を別経路にし、通常のshow_packetsだけで物理的に保存されたsampleをすべて把握したと判断しない。

不明なbitstream filter、fps指定、拡大縮小、音声再圧縮、`-shortest`を保存経路へ入れない。ffprobeのread_intervalsも正確な区間選択ではないため、読んだ結果をsample identityで絞る。

一時ファイル名とreceiptを先に記録し、プロセス異常後はアプリ自身の作成物と特定できるものだけ整理する。クラッシュ直後のrename/receipt不一致は再検証して扱い、成功と推測しない。flushは実施するが、外付け機器や電源断に対する絶対的な永続性までは保証しない。

JSONの記録（セッション・receipt・journal）は、同じパスに対する読み取りと置換を直列化して行う。置換（rename）は宛先を開いているハンドルがあると失敗するため、読み取りは delete 共有を許す共有モードで行い、他プロセスと衝突した場合は共有違反を再試行する。journalの読み書きはプロセス間mutexでも直列化し、別プロセスとの競合で記録を失わないようにする。

## 9. 元動画の削除

保存済みと、元動画を削除してよい状態は別にする。

削除前に必要な条件:

- 固定したExportPlanの全クリップが成功し、正式名で存在する。
- sourceと出力が同じ実体ではない。ハードリンク・reparse point・ボリューム差を確認する。
- source identityと完全内容指紋が一致する。
- 出力file IDと全ファイル指紋がreceiptと一致し、圧縮パケットと提示時刻の検証が有効。
- 各出力を独立したdecoderで最後まで復号し、欠損・破損・想定外のフレーム数がない。
- 編集revisionが保存時から変わっていない。出力の保存場所と未選択場面の消失をユーザーが確認した。

削除確認を表示する前に強検証を済ませる。最後の確認操作後は内容・対象を再確認し、検証前にユーザーがしたクリックを削除の最終許可として流用しない。

通常編集中はsourceのread handleを共有Readで保持し、他プロセスのwrite/deleteを防ぐ方針。削除段階は自分のmpv/workerを閉じて、読み取り＋削除権限のhandleを取得し直す。同じfile IDと指紋を確認し、出力も改変されないhandleを保持してから、元動画のhandleを対象に削除する。パスの差し替え競合で別ファイルを消さない。共有違反なら削除を止め、利用中のアプリを閉じるよう案内する。

完全削除は初版では元動画1件だけ。元フォルダー全体や似た名前の録画へ拡張しない。アプリ外での元動画削除を防ぐことや、システム障害に対するバックアップ提供は製品機能に含めない。

削除サービス（`ISourceRemovalService`）はreceiptを引数で受け取らない。receiptの正本は保存領域（`OutputReceiptStore`）で、削除サービスが自分で読み直す。UIが組み立てたreceiptを渡せる形にすると、呼び出し側が偽のreceiptを渡すだけで照合を素通りできる。実体・内容指紋の再確認は、receiptを引数に取る低レベル実装（`SourceRemovalService`）が行い、公開APIはそれを内部に持つラッパー（Desktopの`VerifiedSourceRemovalService`）だけが実装する。

## 10. キャッシュ・セッション・ログ

```text
%LOCALAPPDATA%/ClipTrim/
  sessions/       schemaVersion付きJSON、編集状態
  receipts/       保存と検証の記録
  cache/          索引、サムネイル、波形、最大256 MiB
  logs/           ローテーションログ、合計最大20 MiB
  learning/       切り方の学習データ（examples / features / pending / models）
```

`learning/` は `cache/` の下に置かない。`CacheManager` は上限を守るために更新時刻の古いものから削除するので、
そこへ学習データを置くと黙って失われる。学習データは元動画を削除した後から作り直せないため、
セッション・receipt と同じ「消してはいけない側」に置く（learning-plan I7）。

セッションは一時JSON→flush→置換で更新する。sourceと同じフォルダーへ勝手にsidecarを増やさない。キャッシュ上限超過は再生成可能な古いデータから整理し、セッション/receiptを消さない。receiptはsourceと出力が存在しない記録を30日後に整理する方針とする。

設定（`settings.json`）も同じ原子置換で書く。以前は `File.WriteAllText` と `File.Move(overwrite)` を直に使っていたため、書き込み途中で落ちると途中までのJSONが残った。設定の保存失敗はアプリを止めないが、握り潰さずログへ1行残す。

自動保存（`ISessionStore.SaveAsync`）のディスク書き込み（flush と置換の retry）はUIスレッドで行わない。呼び出し順に直列化し、古い状態が新しい状態を上書きしないようにする。終了時の `SaveNow` だけは同期で行う（デバウンス待ちの取りこぼしを防ぐ）。

バグ報告にログを添付する際は、元動画のフルパスやファイル名が含まれることを確認できるようにする。自動アップロードはしない。ネット接続は通常動作に不要。

## 11. 検証と技術試作の合格条件

### P0-A: WinUI＋再生

最小ホスト、ボタン、動画領域、IPCだけで実録画を表示する。アプリの全画面を作る前に行う。

- C#/.NET 10とStable Windows App SDKで起動・資源初期化・終了できる。
- RX 9070 XTのD3D11VAを実際に使い、内蔵GPUへの誤選択を検出できる。
- 100/125/150/200%のDPI、混在DPIモニター移動、最大化・最小化復帰、連続リサイズで位置と入力が壊れない。
- 動画クリック後にもSpace/I/O/Tabが正しく働き、時刻入力中にはキーを奪わない。
- ダイアログ、保存先選択、エラー表示が動画に隠れず、動画HWNDが隣の操作を覆わない。
- mpvの起動失敗・crash・hangから編集状態を失わず復旧し、終了後に孤児プロセスを残さない。
- 60Hz等の表示上限と、デコード不足による落ちを区別する。240Hz以上の条件での全フレーム提示は、対応モニターと設定がある場合に別途試験する。

windowモードの統合が不成立なら、WinUIは継続して、同一プロセスlibmpvのcomposition連携を次の候補として評価する。その場合はクラッシュ分離の前提を改めて設計し、別プロセスのポインターをそのまま流用しない。

### P0-B: 無劣化保存

- 映像の全sampleとAACの全保持sampleのpayloadが元と一致。
- 2750フレームfixture、全172安全境界、境界の前後1フレーム、1 GOP、末尾226フレームのGOPで期待列に完全一致。
- 本素材ではフレームduration/PTS間隔が64/15360秒のまま。余計なフレーム・欠落・複製・並べ替え0。
- 出力開始IDRが単独復号でき、終了境界IDRを含まない。
- AAC先行パケットが非提示となり、末尾許容差が仕様内。元の音声gapやoffsetが変わらず、累積するずれがない。
- codec config、色、geometry、音声設定を維持。
- 全復号でエラー0、期待フレーム数に一致。mpvとWindows側の想定再生環境で音声境界を視聴確認する。

CLIだけでP0-Bを満たせない場合、パラメーター調整を繰り返して成功扱いにせず、remux workerへ進む。

### P1以降の障害試験

容量不足、保存先の読み取り専用化、長い日本語パス、名前衝突、処理中断、source/output差し替え、音声なし/複数音声、アプリ強制終了、外付けドライブ切断を扱う。どの場合も検証前の元動画削除を許可しない。

### 性能目標（保証値ではなく実測する設計目標）

| 対象・条件 | 初期目標 |
| --- | --- |
| UI入力の処理 | 通常操作p95で50ms以内。同期的なprobe/export待機を入れない |
| 初回の映像表示 | 本実録画・ローカルSSDで3秒以内 |
| 全体索引 | 本実録画で5秒以内。超えてもUIと再生を止めない |
| シーク | 索引済み素材の30点でp95 700ms以内を目標。cold時は別測定 |
| 通常再生 | 1倍速で音声同期を維持。デコード不足による継続的dropなしを目標 |
| 保存 | 書き出し・hash・復号検証の時間を別計測。根拠のない「一瞬」「実時間の何倍」を表示しない |

初回・cacheあり、電源設定、GPUドライバー、モニターrefresh、ストレージ、同時再生の有無を記録する。冒頭5秒の約533fpsという既存デコード試験を、アプリ全体の合格値へ代用しない。

## 12. 実装の区切り

| 区切り | 成果物 | 次へ進む条件 |
| --- | --- | --- |
| P0 | 再生ホストと保存境界の小さい技術試作、方式の記録 | P0-A/Bの合格、または不足と代替方式の明確化 |
| P1 | 読み込み・GPU再生・正確な範囲モデル | 実素材の範囲と画面が一致 |
| P2 | WinUIタイムライン・範囲一覧・個別MP4一括保存 | 全出力のpayload/時刻検証 |
| P3 | 容量表示・復元・エラー回復・任意の元動画削除 | 障害試験と削除条件を満たす |
| P4 | x64配布物とクリーン環境での起動 | .NET/Windows App SDK/codecツールの別途導入なしで実行 |

各段階で、対象・コマンド・ハッシュ・合否を記録する。現在は設計段階で、P0を通過済みとは扱わない。

## 13. 一次資料と確認範囲

- [WinUI 3 XAML Islands](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/host-controls-existing-desktop-apps): Win32ホストと初期化・入力・DPIの責務。
- [Microsoft C# Island sample](https://github.com/microsoft/WindowsAppSDK-Samples/blob/main/Samples/Islands/cs-winforms-unpackaged/DesktopWindowXamlSourceControl.cs): 公開APIの利用例。サンプルのWinForms使用は本アプリへの採用を意味しない。
- [DesktopWindowXamlSource](https://learn.microsoft.com/en-us/windows/windows-app-sdk/api/winrt/microsoft.ui.xaml.hosting.desktopwindowxamlsource): XAMLのホストAPI。
- [mpv manual](https://mpv.io/manual/stable/): wid、D3D11VA、GPU指定、D3D11 output mode、IPC、表示統計。
- [mpv Windows code](https://github.com/mpv-player/mpv/blob/master/video/out/w32_common.c): 別プロセスの埋め込み・サイズ追従は統合試験が必要。
- [FFmpeg streamcopy/seek](https://ffmpeg.org/ffmpeg.html): seek指定と実際のcopy範囲の制約。
- [ffprobe](https://ffmpeg.org/ffprobe.html): packet、data hash、read_intervals。
- [FFmpeg MP4 muxer 8.1.1](https://github.com/FFmpeg/FFmpeg/blob/n8.1.1/libavformat/movenc.c): AAC roll、edit list、時刻の扱い。特定フラグだけで本仕様への適合を保証しない。
- [FFmpeg MOV demuxer 8.1.1](https://github.com/FFmpeg/FFmpeg/blob/n8.1.1/libavformat/mov.c): 編集情報と提示sampleの扱い。
- [FlushFileBuffers](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers): 保存commit時のflush。
- [WinUI unpackaged配布](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/unpackage-winui-app): runtime同梱の選択。

公開APIの個別の対応は資料で確認した。資料の組み合わせから提案したホスト構成、AAC保持方針、性能目標は本プロジェクトの設計判断であり、実機で検証済みの事実とは区別する。
