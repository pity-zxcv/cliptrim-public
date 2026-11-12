namespace ClipTrim.Core.Editing;

/// <summary>
/// クリップの由来。提案（学習・自動化）から作られたクリップは、保存前に必ず人の確認を要する
/// （design の不変条件 I2、docs/auto-cut-learning-plan.md §6.1）。
/// </summary>
/// <remarks>
/// 既定値は <see cref="Manual"/>。既存の呼び出しと旧セッション JSON は手動のクリップとして扱う。
/// 数値は保存形式（セッション JSON の文字列）に依存しないが、既存値の意味を将来変えないため明示する。
/// </remarks>
public enum ClipOrigin
{
    /// <summary>人が作ったクリップ。確認は要らない。</summary>
    Manual = 0,

    /// <summary>提案から作られたクリップ。保存には <see cref="ReviewState.Approved"/> が必要。</summary>
    Suggested = 1,
}

/// <summary>
/// 提案クリップのプレビュー確認の状態（docs/auto-cut-learning-plan.md §6.1・§6.2）。
/// 提案由来のクリップは未確認で作り、その範囲を動かすと未確認へ戻る。
/// </summary>
/// <remarks>
/// 保存ゲートは <see cref="Pending"/> を拒否する（<see cref="ClipTrim.Core.Planning.ExportableClipSelector"/>）。
/// 確認の完了判定（プレビュー再生が最後まで流れたか）は UI 層が持ち、Core は状態だけを持つ。
/// </remarks>
public enum ReviewState
{
    /// <summary>確認は要らない（手動クリップ）。</summary>
    NotRequired = 0,

    /// <summary>提案クリップで、まだ確認されていない。保存対象から外し、保存も止める。</summary>
    Pending = 1,

    /// <summary>提案クリップの確認が済んだ。保存できる。</summary>
    Approved = 2,
}
