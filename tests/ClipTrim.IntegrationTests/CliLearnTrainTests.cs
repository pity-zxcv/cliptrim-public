using System.Text.Json;
using ClipTrim.Cli;
using ClipTrim.Core.Tests;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.IntegrationTests
{
    /// <summary>
    /// CLI の <c>cliptrim learn train</c> の結合試験。
    /// </summary>
    /// <remarks>
    /// <c>CliCommands.cs</c> / <c>CommandLine.cs</c> / <c>PlanFile.cs</c> はプロジェクトへリンクしてあり、
    /// 試験は副コマンドをそのまま呼ぶ（プロセスは起動しない）。結果 JSON は stdout、進捗は stderr なので、
    /// 呼び出しの間だけ Console を差し替えて JSON を読む。
    /// </remarks>
    public sealed class CliLearnTrainTests : IDisposable
    {
        private const string MediaGateVariable = "CLIPTRIM_MEDIA_TESTS";

        private static bool MediaEnabled =>
            string.Equals(Environment.GetEnvironmentVariable(MediaGateVariable), "1", StringComparison.Ordinal);

        private readonly string _root;
        private readonly ClipTrimPaths _paths;

        public CliLearnTrainTests()
        {
            _root = Path.Combine(Path.GetTempPath(), "ClipTrim.CliLearnTrain", Guid.NewGuid().ToString("N"));
            _paths = new ClipTrimPaths(_root);
            _paths.EnsureDirectories();
        }

        public void Dispose()
        {
            try
            {
                if (Directory.Exists(_root)) Directory.Delete(_root, recursive: true);
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
            }
        }

        /// <summary>cliptrim learn の副コマンドを呼び、終了コードと stdout の JSON を返す。</summary>
        private static async Task<(int Exit, JsonDocument Json)> RunLearnAsync(params string[] args)
        {
            var line = CommandLine.Parse(args);
            var stdout = new StringWriter();
            var stderr = new StringWriter();
            var previousOut = Console.Out;
            var previousError = Console.Error;
            int exit;
            try
            {
                Console.SetOut(stdout);
                Console.SetError(stderr);
                exit = await LearnCommand.RunAsync(line);
            }
            finally
            {
                Console.SetOut(previousOut);
                Console.SetError(previousError);
            }

            return (exit, JsonDocument.Parse(stdout.ToString()));
        }

        /// <summary>合成の録画を <paramref name="count"/> 本、学習例と特徴の両方に書く。</summary>
        private void SeedExamples(int count, int seed = 1234)
        {
            var examples = new LearningExampleStore(_paths);
            var features = new FeatureStore(_paths);
            foreach (var sample in SyntheticRecording.Create(count, seed: seed, secondsPerRecording: 20.0))
            {
                examples.Save(sample.Example);
                features.Save(sample.Example.SourceSha256, sample.Signals);
            }
        }

        [Fact]
        public async Task 学習例が足りないときはfail_openでreadyFalseを返す()
        {
            SeedExamples(2);

            var (exit, json) = await RunLearnAsync("train", "--data-dir", _root);

            Assert.Equal(0, exit);
            var root = json.RootElement;
            Assert.Equal("learn", root.GetProperty("command").GetString());
            Assert.Equal("train", root.GetProperty("subcommand").GetString());
            Assert.False(root.GetProperty("ready").GetBoolean());
            Assert.False(root.GetProperty("saved").GetBoolean());

            // モデルも世代の鎖も作られない。
            var models = new ModelStore(_paths);
            Assert.Null(models.CurrentModelId());
            Assert.Empty(Directory.EnumerateFiles(_paths.ModelsDirectory, "*.json"));
        }

        [Fact]
        public async Task 学習して採用モデルを保存しlearn_statusからも見える()
        {
            const int count = 10;
            SeedExamples(count);

            var (exit, json) = await RunLearnAsync("train", "--data-dir", _root);

            Assert.Equal(0, exit);
            var root = json.RootElement;
            Assert.True(root.GetProperty("ready").GetBoolean());
            Assert.True(root.GetProperty("accepted").GetBoolean());
            Assert.True(root.GetProperty("saved").GetBoolean());
            Assert.False(root.GetProperty("forced").GetBoolean());
            var modelId = root.GetProperty("modelId").GetString();
            Assert.False(string.IsNullOrEmpty(modelId));

            // 世代の鎖の末尾が新モデル（learn suggest はここから読む）。
            var models = new ModelStore(_paths);
            Assert.Equal(modelId, models.CurrentModelId());
            var model = models.TryLoad(modelId!);
            Assert.NotNull(model);
            Assert.True(model!.IsValid());
            Assert.Equal(count, model.ExampleCount);
            Assert.True(File.Exists(Path.Combine(_paths.ModelsDirectory, modelId + ".json")));

            // learn status が同じ保存領域を数える。
            var (statusExit, statusJson) = await RunLearnAsync("status", "--data-dir", _root);
            Assert.Equal(0, statusExit);
            var status = statusJson.RootElement;
            Assert.Equal(count, status.GetProperty("trainableExamples").GetInt32());
            Assert.True(status.GetProperty("bytes").GetProperty("models").GetInt64() > 0);
        }

        [Fact]
        public async Task 保存したモデルをlearn_suggestが採用中モデルとして読む()
        {
            // 実ファイルの索引・音声抽出が要るので ffmpeg 込みの試験（CLIPTRIM_MEDIA_TESTS=1）。
            if (!MediaEnabled) return;

            SeedExamples(10);
            await RunLearnAsync("train", "--data-dir", _root);

            var models = new ModelStore(_paths);
            var modelId = models.CurrentModelId();
            Assert.NotNull(modelId);

            var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
            var (exit, json) = await RunLearnAsync("suggest", source, "--data-dir", _root);

            Assert.Equal(0, exit);
            var root = json.RootElement;
            var model = root.GetProperty("model");
            Assert.Equal(JsonValueKind.Object, model.ValueKind);
            Assert.Equal(modelId, model.GetProperty("modelId").GetString());
            Assert.Equal(JsonValueKind.Array, root.GetProperty("ranges").ValueKind);
        }

        [Fact]
        public async Task 現行より悪いモデルは据え置きでforceなら保存する()
        {
            SeedExamples(10);

            // 1 回目: 普通に採用・保存される。
            var (firstExit, firstJson) = await RunLearnAsync("train", "--data-dir", _root);
            Assert.Equal(0, firstExit);
            var firstId = firstJson.RootElement.GetProperty("modelId").GetString();
            Assert.False(string.IsNullOrEmpty(firstId));
            var recall = firstJson.RootElement.GetProperty("metrics").GetProperty("clipRecall").GetDouble();

            // 再現率を +0.5 盛った強い現行モデルを植える（同じ学習データなら同じ成績になるので、
            // 採否の分岐だけを確実に試せる）。
            var models = new ModelStore(_paths);
            var trained = models.TryLoad(firstId!);
            Assert.NotNull(trained);
            var champion = trained! with
            {
                ModelId = "model-strong",
                Metrics = trained.Metrics with { ClipRecall = recall + 0.5 },
            };
            models.Save(champion);
            models.AppendGeneration(champion.ModelId);
            Assert.Equal("model-strong", models.CurrentModelId());

            // 2 回目: 据え置き（saved: false で正常終了。現行は維持）。
            var (rejectedExit, rejectedJson) = await RunLearnAsync("train", "--data-dir", _root);
            Assert.Equal(0, rejectedExit);
            var rejected = rejectedJson.RootElement;
            Assert.True(rejected.GetProperty("ready").GetBoolean());
            Assert.False(rejected.GetProperty("accepted").GetBoolean());
            Assert.False(rejected.GetProperty("saved").GetBoolean());
            Assert.False(rejected.GetProperty("forced").GetBoolean());
            Assert.Equal("model-strong", models.CurrentModelId());

            // --force なら採否を飛ばして保存する。
            var (forcedExit, forcedJson) = await RunLearnAsync("train", "--data-dir", _root, "--force");
            Assert.Equal(0, forcedExit);
            var forced = forcedJson.RootElement;
            Assert.True(forced.GetProperty("ready").GetBoolean());
            Assert.True(forced.GetProperty("forced").GetBoolean());
            Assert.True(forced.GetProperty("saved").GetBoolean());
            var forcedId = forced.GetProperty("modelId").GetString();
            Assert.NotEqual("model-strong", forcedId);
            Assert.Equal(forcedId, models.CurrentModelId());
            Assert.NotNull(models.TryLoad(forcedId!));
        }
    }
}

namespace ClipTrim.Cli
{
    /// <summary>
    /// CLI 本体（src/ClipTrim.Cli/Program.cs）の終了コードと同じ値。
    /// Program.cs は Main を持つので試験プロジェクトへリンクできず、
    /// リンクした CliCommands.cs が参照する定数だけをここで定義する。
    /// </summary>
    internal static class Program
    {
        public const int ExitSuccess = 0;
        public const int ExitError = 1;
        public const int ExitVerificationFailed = 2;
    }
}
