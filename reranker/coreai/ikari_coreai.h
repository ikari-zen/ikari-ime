// Core AI の薄い口（ADR 0091 §4、§10.2。契約）。実装は Swift の静的ライブラリ（レーン L1）、呼ぶのは reranker/src/coreai.rs だけ。
//
// - Core AI の公開の口が Swift にしか無いので、ここだけ Swift を置く。Swift に置くのは、非同期の呼び出しを待つこと、
//   NDArray への写し、誤りの固定の番号への変換だけ。判断（形、入力の組み立て、表引き、ID の検査、失敗のあと）は Rust。
// - どの関数も、終わるまで呼んだスレッドで待つ。採点は途中で止まらない。
// - macOS 27 未満では、どの関数も IKARI_COREAI_UNAVAILABLE を返す（起動は止めない）。
// - 文字列は UTF-8 で、長さを渡す（NUL で終わらない）。誤りの文（パスを含みうる）は返さない。番号だけ。
#ifndef IKARI_COREAI_H
#define IKARI_COREAI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// 返り値（固定。reranker/src/coreai.rs の CoreAiError と 1 対 1）
#define IKARI_COREAI_OK 0
#define IKARI_COREAI_UNAVAILABLE 1 // この OS・このビルドでは使えない
#define IKARI_COREAI_BAD_ARGUMENT 2 // 引数の形が違う（null、長さ、名前、形、型）
#define IKARI_COREAI_LOAD_FAILED 3 // 読み込めない（その名前の関数が無いときも）
#define IKARI_COREAI_SCORE_FAILED 4 // 推論に失敗した
#define IKARI_COREAI_CACHE_FAILED 5 // キャッシュの項目を消せない

// 要素の型
#define IKARI_COREAI_DTYPE_I32 1
#define IKARI_COREAI_DTYPE_F16 2

// 読んだ関数 1 つ（中身は見せない）
typedef struct IkariCoreAiModel IkariCoreAiModel;

// 名前つきの配列 1 つ（C の順で詰めた、リトルエンディアンの要素）。入力では data を読むだけ、出力では書く。
// data と name と shape は呼ぶ側のもので、呼び出しの間だけ生きている
typedef struct IkariCoreAiTensor {
    const char *name;
    size_t name_len;
    int32_t dtype; // IKARI_COREAI_DTYPE_*
    const size_t *shape;
    size_t rank;
    void *data;
    size_t byte_len; // 形の要素数 × 要素の大きさ
} IkariCoreAiTensor;

// 1. 機種の語（AIModel.deviceArchitectureName の文字列そのまま）を out に書き、長さを *out_len に書く。
// cap に入らなければ何も書かずに IKARI_COREAI_BAD_ARGUMENT
int32_t ikari_coreai_device_arch(char *out, size_t cap, size_t *out_len);

// 2. path の .aimodelc から、function の名前の関数を読む。成功したら *out に置く（ikari_coreai_free で捨てる）
int32_t ikari_coreai_load(const char *path, size_t path_len, const char *function, size_t function_len,
                          IkariCoreAiModel **out);

// 3. 1 回採点する
int32_t ikari_coreai_score(IkariCoreAiModel *model, const IkariCoreAiTensor *inputs, size_t input_count,
                           const IkariCoreAiTensor *outputs, size_t output_count);

// 4. path のモデルの、端末のキャッシュの項目を消す（AIModelCache.deleteEntries）。いつ呼ぶかは Rust が決める
int32_t ikari_coreai_delete_cache_entries(const char *path, size_t path_len);

// 5. 捨てる（null なら何もしない）
void ikari_coreai_free(IkariCoreAiModel *model);

#ifdef __cplusplus
}
#endif

#endif
