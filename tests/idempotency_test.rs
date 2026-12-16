//! Idempotency checks: formatting the output again must not change it.

use libpgfmt::error::FormatError;
use libpgfmt::style::Style;
use libpgfmt::{format, format_plpgsql};
use pretty_assertions::assert_eq;

type Formatter = fn(&str, Style) -> Result<String, FormatError>;

/// Format `sql` twice, check that the second pass changes nothing, and return
/// the output.
fn format_stable(run: Formatter, sql: &str, style: Style) -> String {
    let first = run(sql, style).unwrap_or_else(|e| panic!("{style}: first pass: {e}"));
    let second = run(&first, style).unwrap_or_else(|e| panic!("{style}: second pass: {e}"));
    assert_eq!(second, first, "{style}: second pass changed the output");
    first
}

fn assert_idempotent(sql: &str) {
    for &style in Style::ALL {
        format_stable(format, sql, style);
    }
}

/// gmr/pgfmt#15: the JOIN after UPDATE ... FROM moved right on each pass.
#[test]
fn update_from_join_is_idempotent() {
    assert_idempotent(
        "UPDATE _foo
   SET banana = c.banana
  FROM local.fruit AS c
  JOIN local.berry ON berry.bar = c.bar
 WHERE berry.x = _foo.x;",
    );
}

#[test]
fn delete_using_join_is_idempotent() {
    assert_idempotent(
        "DELETE FROM _foo
 USING local.fruit AS c
  JOIN local.berry ON berry.bar = c.bar
 WHERE berry.x = _foo.x;",
    );
}

/// A wide JOIN keyword sets the river width for UPDATE FROM and DELETE USING.
#[test]
fn dml_join_keyword_sets_river_width() {
    let update = format(
        "UPDATE t SET x = b.x FROM a LEFT JOIN b ON a.id = b.id WHERE a.y = 1;",
        Style::Aweber,
    )
    .unwrap();
    assert_eq!(
        update,
        "   UPDATE t
      SET x = b.x
     FROM a
LEFT JOIN b
       ON a.id = b.id
    WHERE a.y = 1;"
    );
    let delete = format(
        "DELETE FROM t USING a LEFT JOIN b ON a.id = b.id WHERE a.y = 1;",
        Style::Aweber,
    )
    .unwrap();
    assert_eq!(
        delete,
        "DELETE
     FROM t
    USING a
LEFT JOIN b
       ON a.id = b.id
    WHERE a.y = 1;"
    );
}

/// #89: a run of comments placed on one output line came out reversed, and
/// was reversed again on each pass.
#[test]
fn comment_runs_keep_their_order() {
    let cases: [(Formatter, &str); 5] = [
        (
            format_plpgsql,
            "\nBEGIN\n  PERFORM 1; -- c1\n  -- c2\n  -- c3\n  -- c4\n  RETURN 1;\nEND;\n",
        ),
        (
            format_plpgsql,
            "\nBEGIN\n  PERFORM 1;\n  -- c1\n  -- c2\n  -- c3\n  -- c4\n  RETURN 1;\nEND;\n",
        ),
        (
            format_plpgsql,
            "\nBEGIN\n  PERFORM 1; -- c1\n  /* c2 */\n  -- c3\n  /* c4 */\n  RETURN 1;\nEND;\n",
        ),
        (
            format,
            "SELECT a, -- c1\n  -- c2\n  -- c3\n  -- c4\n  b FROM t;",
        ),
        // The comments follow different tokens that are joined on one line.
        (
            format,
            "SELECT f(a, -- c1\n  b, -- c2\n  c, -- c3\n  d -- c4\n  ) FROM t;",
        ),
    ];
    for (run, sql) in cases {
        for &style in Style::ALL {
            let output = format_stable(run, sql, style);
            let found: Vec<_> = ["c1", "c2", "c3", "c4"]
                .iter()
                .map(|c| {
                    output
                        .find(c)
                        .unwrap_or_else(|| panic!("{style}: lost {c}"))
                })
                .collect();
            assert!(found.is_sorted(), "{style}: out of order:\n{output}");
        }
    }
}
