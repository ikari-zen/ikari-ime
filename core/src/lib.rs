//! ikari-core: 変換エンジン（辞書、ラティス、Ranker、入力）。ADR 0001 §4、ADR 0002。

pub mod analysis;
pub mod candidate;
pub mod context;
pub mod context_carry;
pub mod converter;
pub mod dict;
pub mod emoji;
pub mod pos;
pub mod postal;
pub mod ranker;
pub mod rewriter;
pub mod user;
pub mod vectors;

mod lattice;
mod mapped;
mod nbest;
mod regular_file;

pub use analysis::{
    AnalyzedContext, CONTEXT_WINDOW_CHARS, ContextAnalyzer, ContextToken, LatticeContextAnalyzer,
    NullAnalyzer,
};
pub use candidate::{Candidate, CandidateMarks, CandidateOrigin, Segment};
pub use context::{Commit, Context};
pub use context_carry::{
    CarryJoint, CarryParams, ComposedLeft, FieldLeft, LeftOrigin, LeftSources, compose_left,
};
pub use converter::{
    AdverbNounRule, CommitEvent, CompoundWordRule, Conversion, ConvertError, ConvertOptions,
    Converter, ConverterBuilder, KatakanaLikeRule, LmBudget, NounSuffixRule, NounSuruRule,
    NumeralCounterRule, NumeralCoverRule, Page, SegmentChoice, SegmentCommit, SegmentError,
    SegmentLayout, SegmentSpan, Segmented, SegmentedOrigin, VolitionalRule,
};
#[cfg(feature = "dev-knobs")]
pub use converter::{
    AlignReport, AlignStatus, BosReport, EdgeRuleReport, OverrideError, PathReport, WordReport,
};
pub use dict::{
    ConjRule, DenseGrammar, DictError, Dictionary, DictionarySet, GRAMMAR_FILE_NAME, Grammar,
    GrammarFile, IME_EXCLUDED, InMemoryDictionary, Lemma, LoadedDict, PosInfo,
    SYSTEM_DICT_FILE_NAME, SystemDictionary, UnknownParams, VECTORS_FILE_NAME, WordEntry, WordId,
    open_dir,
};
#[cfg(feature = "dev-knobs")]
pub use dict::{
    HintOutcome, KeyLookup, KeyResolution, NotSystemSlot, PenaltyOverrides, TargetError, WordKey,
    penalty_for_target_total,
};
pub use emoji::{EMOJI_TSV_FILE_NAME, EmojiError, EmojiTable};
pub use postal::{POSTAL_TSV_FILE_NAME, PostalError, PostalMatch, PostalTable};
pub use ranker::{
    CompositeRanker, CostRanker, DocumentCacheConfig, DocumentCacheRanker, KanaStyleConfig,
    KanaStyleParseError, KanaStyleRanker, KanaStyleTable, LearningConfig, LearningRanker,
    LeftContextConfig, LeftContextRanker, ProfileConfig, ProfileRanker, RankInput, Ranker,
    RankerConfigError, TopicConfig, TopicRanker,
};
#[cfg(feature = "dev-knobs")]
pub use ranker::{MarkList, MarkListError, MarkListRanker, MarkMode};
pub use rewriter::{
    CalculatorRewriter, Clock, DateOptions, DateRewriter, EmoticonRewriter, FixedClock,
    LocalDateTime, NumberRewriter, PostalOptions, PostalRewriter, RewriteCandidate, RewriteInput,
    RewritePosition, Rewriter, SymbolRewriter, SystemClock, TableParseError, UnicodeOptions,
    UnicodeRewriter, WeekdayRewriter,
};
pub use user::{
    LayerSel, LearningStore, Profile, ProfileDomain, ProfileWeight, UserDataError, UserDictionary,
    UserDir,
};
pub use vectors::{WordVectors, open_vectors};
