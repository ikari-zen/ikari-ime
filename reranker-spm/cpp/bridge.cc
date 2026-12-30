// 本家 SentencePiece の「読み込み」と「encode（id の列）」だけを C の口にする。
#include <cstddef>
#include <memory>
#include <vector>

#include "sentencepiece_processor.h"

using sentencepiece::SentencePieceProcessor;

extern "C" {

// 失敗は nullptr。
SentencePieceProcessor *ikari_spm_load(const char *path, size_t path_len) noexcept {
  auto spp = std::make_unique<SentencePieceProcessor>();
  if (!spp->Load(absl::string_view(path, path_len)).ok()) return nullptr;
  return spp.release();
}

void ikari_spm_free(SentencePieceProcessor *spp) noexcept { delete spp; }

// id の数を返す。失敗は -1。数が cap 以下のときだけ out に書く。
ptrdiff_t ikari_spm_encode(const SentencePieceProcessor *spp, const char *text, size_t text_len, int *out,
                           size_t cap) noexcept {
  std::vector<int> ids;
  if (!spp->Encode(absl::string_view(text, text_len), &ids).ok()) return -1;
  if (ids.size() <= cap) {
    for (size_t i = 0; i < ids.size(); ++i) out[i] = ids[i];
  }
  return static_cast<ptrdiff_t>(ids.size());
}

}  // extern "C"
