# 本家 SentencePiece（固定した source）と、薄いつなぎ（bridge.cc）を静的にビルドする。
# 依存の source は build.rs が FETCHCONTENT_SOURCE_DIR_* で渡し、FETCHCONTENT_FULLY_DISCONNECTED でビルド中の取得を止める。
cmake_minimum_required(VERSION 3.20)
project(spm_bridge LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

add_subdirectory("${SPM_SOURCE_DIR}" spm EXCLUDE_FROM_ALL)

add_library(spm_bridge STATIC bridge.cc)
target_link_libraries(spm_bridge PUBLIC sentencepiece-static absl::status absl::strings)
