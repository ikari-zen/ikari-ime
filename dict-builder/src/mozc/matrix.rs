//! Mozc の連接表（connection_single_column.txt）を読む。
//!
//! 1 行目が ID の数 `n`、続く `n * n` 行がコストで、並びは `前の語の右 ID * n + 次の語の左 ID`。
//! grammar.bin（と `Matrix`）は `次の語の左 ID * n + 前の語の右 ID` なので、転置して入れる。
//! 向きを取り違えてもエラーにはならない。根拠は実物の値（`tests/mozc_real.rs`）: 文末（n → EOS）がすべて 0 で、
//! 文頭（BOS → n）に値があり、「し → ます」が「ます → し」より安い。

use std::path::Path;

use crate::matrix::Matrix;
use crate::{BuildError, input_error, open_reader, read_line_at};

pub fn read_connection(path: &Path, id_count: usize) -> Result<Matrix, BuildError> {
    let mut reader = open_reader(path)?;
    let mut line = String::new();
    read_line_at(&mut reader, &mut line, path, 1)?;
    let size = line
        .parse::<u16>()
        .ok()
        .filter(|&n| n > 0 && usize::from(n) == id_count)
        .ok_or_else(|| {
            input_error(
                path,
                1,
                format!("the size `{line}` must equal the number of ids ({id_count})"),
            )
        })?;

    let n = usize::from(size);
    let mut costs = vec![0i16; n * n];
    let mut lineno = 1;
    for prev_right in 0..n {
        for next_left in 0..n {
            lineno += 1;
            if read_line_at(&mut reader, &mut line, path, lineno)? == 0 {
                return Err(input_error(
                    path,
                    lineno,
                    format!("too few costs: {} expected", n * n),
                ));
            }
            costs[next_left * n + prev_right] = line.parse().map_err(|_| {
                input_error(path, lineno, format!("cost `{line}` does not fit in i16"))
            })?;
        }
    }
    if read_line_at(&mut reader, &mut line, path, lineno + 1)? > 0 {
        return Err(input_error(
            path,
            lineno + 1,
            format!("too many costs: {} expected", n * n),
        ));
    }
    Ok(Matrix {
        prev_right_size: size,
        next_left_size: size,
        costs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, id_count: usize) -> Result<Matrix, BuildError> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connection.txt");
        std::fs::write(&path, text).unwrap();
        read_connection(&path, id_count)
    }

    #[test]
    fn file_order_is_prev_right_then_next_left() {
        // 0 = BOS/EOS、1 = 名詞、2 = 助詞。行の頭が前の語
        let matrix = read("3\n0\n10\n20\n0\n11\n12\n0\n21\n22\n", 3).unwrap();
        assert_eq!(matrix.cost(0, 1), 10, "BOS -> noun");
        assert_eq!(matrix.cost(1, 0), 0, "noun -> EOS");
        assert_eq!(matrix.cost(1, 2), 12, "noun -> particle");
        assert_eq!(matrix.cost(2, 1), 21, "particle -> noun");
    }

    #[test]
    fn size_and_count_must_match() {
        assert!(read("2\n0\n1\n2\n3\n", 2).is_ok());
        for (bad, ids) in [
            ("", 2),
            ("0\n", 0),
            ("2\n0\n1\n2\n3\n", 3),
            ("2\n0\n1\n2\n", 2),
            ("2\n0\n1\n2\n3\n4\n", 2),
            ("2\n0\n1\n2\n40000\n", 2),
            ("2\n0\n1\n2\nx\n", 2),
        ] {
            assert!(
                matches!(read(bad, ids), Err(BuildError::Input { .. })),
                "{bad:?}"
            );
        }
    }
}
