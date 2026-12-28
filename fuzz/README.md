# ikari-fuzz（版を出す前のパーサ fuzz）

[docs/security-design.md](../docs/security-design.md) §5.2 に基づき、利用者が書ける場所の入力を読むパーサへでたらめな入力を一定時間流すための独立クレート（#673）。

- 追加の外部クレート依存を持たない（`Cargo.lock` に外部依存を増やさず、オフライン版の通信検査にも影響しない）。
- 通常の `cargo test -p ikari-fuzz` は全ターゲットの短時間スモークのみを実行し、長時間の実行は版を出す前に手動で行う。
- 追加の外部ツールや nightly ツールチェーンは不要で、`rust-toolchain.toml` の stable Rust だけで動く。

## 対象ターゲット一覧

| ターゲット | 対象パーサ |
| --- | --- |
| `settings` | `settings.tsv`（`validate`）、`parse_bundle_id_list`、`KeyChord::parse` |
| `user-data` | `UserDictionary::parse` / `parse_mozc`、`LearningStore::validate_text`、`Profile::parse_settings`、`IngestSources::parse`、`VocabularyPack::parse`、`validate_export` / `check_export` |
| `dict-format` | `parse_dict_layout`、`parse_grammar_layout`、`parse_vectors_layout` |
| `resource` | `Manifest::from_json`、`fetch_report::parse_line` |
| `core-ai` | `ustar`（取得した Core AI の tar）、`core_ai::parse_manifest`、`core_ai::unpack_with` |
| `ipc` | `read_frame_limited`、`bridge::frame_codec::{decode_body, FrameDecoder::feed}`、`lm::host::proto::{Request::decode, Reply::decode}` |
| `input-tables` | `RomajiTable::parse`、`PostalTable::from_tsv_str`、`EmojiTable::from_tsv`、`SymbolRewriter::from_tsv` |

## 実行方法

```sh
# ターゲット一覧の表示
cargo run --release -p ikari-fuzz -- --list

# 版を出す前の標準実行（全 7 ターゲットを各 60 秒）
cargo run --release -p ikari-fuzz -- --seconds 60

# 特定のターゲットだけ実行
cargo run --release -p ikari-fuzz -- --seconds 120 --target dict-format

# 単体スモークテスト
cargo test -p ikari-fuzz
```

## クラッシュ（panic）が見つかったとき

panic を捕捉すると `fuzz/artifacts/<target>-crash-<hex>.bin` に再現入力を保存して非 0 で終了する。

1. 再現確認:
   ```sh
   cargo run --release -p ikari-fuzz -- --replay <target> fuzz/artifacts/<ファイル名>
   ```
2. 該当パーサを修正し、最小化した再現入力をその crate の通常の単体テスト（`#[test]`）へ追加する。
3. `fuzz/artifacts/` は `.gitignore` 済みなので、そのままコミットしない。
