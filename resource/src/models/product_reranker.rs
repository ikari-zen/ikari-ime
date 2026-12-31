//! 製品の ikari-reranker の行のうち、公開用の束から決まる値。**生成物。手で直さない**
//! （`cargo xtask model row --bundle <束> --write` が、束の実物と照らして書く。docs/reranker-release-swap.md）

use super::ModelFile;

pub(super) const ID: &str = "ikari-reranker-310m-20261230-2240";
pub(super) const DISPLAY_NAME: &str = "ikari-reranker 310m";
pub(super) const TAR_URL: &str = "https://github.com/ikari-zen/ikari-reranker/releases/download/310m-20261230-2240/ikari-reranker-310m-20261230-2240-int8.tar";
pub(super) const TAR_SHA256: &str =
    "5555bd84b10cb320bdac9fdc88922291bc7326f6815446678e564dd17c168eb9";
pub(super) const TAR_SIZE: u64 = 397_561_856;
pub(super) const INPUTS_VERSION: u32 = 2;
pub(super) const FILES: &[ModelFile] = &[
    ModelFile {
        path: "LICENSE.txt",
        sha256: "23ee78c8bae49cf08ea2f0c84945c66b987ebe4520881fb51b3dad4fb43d07c2",
        size: 20_137,
    },
    ModelFile {
        path: "NOTICE.txt",
        sha256: "1971266530a2216853aa94688340a30b1f814e5bce05a3e7a31f1a96999246cc",
        size: 13_548,
    },
    ModelFile {
        path: "README.md",
        sha256: "beb2872785bf5c841b60529a200f8a8772fd1b2e20a373bbae7311519283678a",
        size: 4_401,
    },
    ModelFile {
        path: "compiled/ikari-reranker-int8.mlmodelc/analytics/coremldata.bin",
        sha256: "30eb15f5b2cfbfae89198a2fbb14f696a4d5cc8fbcf305f86fae612c6c37ccc8",
        size: 243,
    },
    ModelFile {
        path: "compiled/ikari-reranker-int8.mlmodelc/coremldata.bin",
        sha256: "20048952660b55ecd1758c94e346d2343823f0c8e94d44533709c07582087da2",
        size: 525,
    },
    ModelFile {
        path: "compiled/ikari-reranker-int8.mlmodelc/model.mil",
        sha256: "deb13793ecaa1bf391c22858d43b16a5cb0170b95c4879fca92246a18e1b7f61",
        size: 1_861_169,
    },
    ModelFile {
        path: "compiled/ikari-reranker-int8.mlmodelc/weights/weight.bin",
        sha256: "dae674275f76968ffb29843ecce295a93769f9017d2e2c983b23ddac5e5e62c3",
        size: 393_811_648,
    },
    ModelFile {
        path: "ikari-reranker-coreml.json",
        sha256: "ba3760e135b9f4307e5a3bf42384d3126baa33b7cf00ce4bb84d5ca11369e69f",
        size: 3_397,
    },
    ModelFile {
        path: "ikari-reranker-model.json",
        sha256: "11a8fdab2e648429aba90515b49ae519fd979c0e395f5bf75903f9abdb46f017",
        size: 1_758,
    },
    ModelFile {
        path: "manifest.json",
        sha256: "87393077164187bce8d337e747051965de69a6428c54502164bd2a5350631ad0",
        size: 3_271,
    },
    ModelFile {
        path: "tokenizer.model",
        sha256: "008293028e1a9d9a1038d9b63d989a2319797dfeaa03f171093a57b33a3a8277",
        size: 1_831_879,
    },
];
