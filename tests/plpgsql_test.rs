use libpgfmt::{format_plpgsql, style::Style};

// Regression: a plain `IF ... THEN ... END IF` previously hung forever because
// format_stmt_if never advanced past the closing `kw_if` of `END IF`.
#[test]
fn if_then_end_if_terminates() {
    let body = "BEGIN\n  IF x = 1\n  THEN\n    v := y;\n  END IF;\nEND";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    let expected = "\
BEGIN
  IF x = 1 THEN
    v := y;
  END IF;
END;";
    assert_eq!(result, expected, "\nGot:\n{result}");
}

#[test]
fn if_elsif_else_terminates() {
    let body = "BEGIN\n  IF a THEN\n    v := 1;\n  ELSIF b THEN\n    v := 2;\n  ELSE\n    v := 3;\n  END IF;\nEND";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    let expected = "\
BEGIN
  IF a THEN
    v := 1;
  ELSIF b THEN
    v := 2;
  ELSE
    v := 3;
  END IF;
END;";
    assert_eq!(result, expected, "\nGot:\n{result}");
}

// Regression: declarations using multi-word type names, DEFAULT, and ALIAS FOR
// a positional parameter previously failed to parse (grammar gaps), and the
// ALIAS form dropped its target when formatting.
#[test]
fn declarations_types_default_alias() {
    let body = "DECLARE\n  a character varying(50);\n  b double precision;\n  c timestamp with time zone;\n  d integer DEFAULT 0;\n  username ALIAS FOR $1;\nBEGIN\n  NULL;\nEND";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    let expected = "\
DECLARE
  a character varying(50);
  b double precision;
  c timestamp with time zone;
  d integer DEFAULT 0;
  username ALIAS FOR $1;
BEGIN
  NULL;
END;";
    assert_eq!(result, expected, "\nGot:\n{result}");
}

// Regression: `RETURN NEXT` (bare) failed to parse, and the formatter dropped
// the NEXT keyword.
#[test]
fn return_next_bare() {
    let body = "BEGIN\n  RETURN NEXT;\nEND";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    assert_eq!(result, "BEGIN\n  RETURN NEXT;\nEND;", "\nGot:\n{result}");
}

// Regression: a FOR loop over a query dropped the query text after IN.
#[test]
fn for_over_query_keeps_query() {
    let body = "BEGIN\n  FOR r IN SELECT id FROM t LOOP\n    RETURN NEXT r;\n  END LOOP;\nEND";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    assert!(
        result.contains("FOR r IN SELECT id FROM t LOOP"),
        "query dropped from FOR clause:\n{result}"
    );
    assert!(result.contains("RETURN NEXT r;"), "\nGot:\n{result}");
}

// Regression (#26): the EXCEPTION handler body was dropped, leaving a bare
// EXCEPTION keyword, because the code looked for proc_conditions/proc_sect as
// direct children of exception_sect instead of inside each proc_exception node.
#[test]
fn exception_handler_body_preserved() {
    let body = "BEGIN NULL; EXCEPTION WHEN OTHERS THEN RAISE; END";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    let expected = "\
BEGIN
  NULL;
EXCEPTION
  WHEN OTHERS THEN
    RAISE;
END;";
    assert_eq!(result, expected, "\nGot:\n{result}");
}

// Regression (#32): RAISE ... USING options (ERRCODE, MESSAGE, ...) were
// dropped because only raise_level/string_literal/sql_expression were matched.
#[test]
fn raise_using_options_preserved() {
    let body = "BEGIN RAISE EXCEPTION 'bad %', x USING ERRCODE = '22000', MESSAGE = 'boom'; END";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    let expected = "\
BEGIN
  RAISE EXCEPTION 'bad %', x USING ERRCODE = '22000', MESSAGE = 'boom';
END;";
    assert_eq!(result, expected, "\nGot:\n{result}");
}

// Regression (#32): additional RAISE ... USING option keywords (DETAIL, HINT)
// are preserved alongside ERRCODE.
#[test]
fn raise_using_detail_hint_options_preserved() {
    let body = "BEGIN RAISE EXCEPTION 'bad' USING DETAIL = 'd', HINT = 'h', ERRCODE = '22000'; END";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    let expected = "\
BEGIN
  RAISE EXCEPTION 'bad' USING DETAIL = 'd', HINT = 'h', ERRCODE = '22000';
END;";
    assert_eq!(result, expected, "\nGot:\n{result}");
}

// Regression: format_plpgsql falls back to SQL formatting when the body is not
// PL/pgSQL (e.g. a LANGUAGE sql function body), rather than erroring.
#[test]
fn sql_body_fallback() {
    let body = "WITH t AS (SELECT 1 AS n) SELECT n FROM t";
    let result = format_plpgsql(body, Style::Aweber).unwrap();
    assert!(result.contains("SELECT"), "\nGot:\n{result}");
    assert!(result.trim_end().ends_with(';'), "\nGot:\n{result}");
}

// https://github.com/gmr/libpgfmt/issues/69 and #70: block labels, end labels,
// compiler directives, a bound cursor's query and comments are kept, and a
// nested block ends with `;`. The output parses and is a fixed point.
#[test]
fn plpgsql_keeps_labels_directives_cursors_comments_and_nested_terminators() {
    let body = "#variable_conflict use_variable\n<<outerblock>>\nDECLARE\n    c CURSOR IS SELECT * FROM t ORDER BY a;\nBEGIN\n    BEGIN\n        -- standalone\n        NULL; -- inner\n    END;\n    COMMIT;\nEND outerblock";
    for &style in Style::ALL {
        let once = format_plpgsql(body, style).unwrap();
        for piece in [
            "#variable_conflict use_variable",
            "<<outerblock>>",
            "CURSOR IS SELECT * FROM t ORDER BY a;",
            "-- inner",
            "-- standalone",
            " outerblock;",
        ] {
            assert!(
                once.contains(piece) || once.to_lowercase().contains(&piece.to_lowercase()),
                "\nStyle: {style}\nmissing {piece:?} in:\n{once}"
            );
        }
        let twice = format_plpgsql(&once, style).unwrap_or_else(|e| {
            panic!("\nStyle: {style}\nFormatted to:\n{once}\nWhich fails: {e}")
        });
        assert_eq!(once, twice, "\nStyle: {style}");
    }
}

// A bound cursor's query that ends in a `--` comment keeps its `;` on the next
// line, out of the comment, so the output still parses.
#[test]
fn plpgsql_cursor_query_ending_in_line_comment_keeps_terminator() {
    let body = "DECLARE\n    c CURSOR FOR SELECT 1 -- note\n;\nBEGIN\n    OPEN c;\nEND";
    for &style in Style::ALL {
        let once = format_plpgsql(body, style).unwrap();
        assert!(
            once.contains("-- note\n;"),
            "\nStyle: {style}\nGot:\n{once}"
        );
        let twice = format_plpgsql(&once, style).unwrap_or_else(|e| {
            panic!("\nStyle: {style}\nFormatted to:\n{once}\nWhich fails: {e}")
        });
        assert_eq!(once, twice, "\nStyle: {style}");
    }
}

/// A comment on its own line stays above the code it describes. It moved up
/// to the end of the statement before it.
#[test]
fn standalone_comments_stay_above_their_code() {
    let body = "DECLARE
  -- the id
  a int;
BEGIN
  PERFORM 1; -- trailing
  -- explains the IF
  -- in two lines
  IF a THEN
    -- in then
    b := 1;
    -- end of then
  ELSE
    b := 2;
  END IF;
  /* explains
     the RETURN */
  RETURN 1;
  -- tail
END;";
    assert_eq!(format_plpgsql(body, Style::Aweber).unwrap(), body);
}

/// A comment next to an expression hides neither the expression nor the
/// keyword or `;` after it.
#[test]
fn comment_next_to_expression_does_not_hide_code() {
    for (statement, expected) in [
        ("IF a -- c\n THEN NULL; END IF;", "IF a THEN -- c"),
        ("IF -- c\n a THEN NULL; END IF;", "IF a THEN -- c"),
        ("WHILE a -- c\n LOOP NULL; END LOOP;", "WHILE a LOOP -- c"),
        (
            "FOR r IN SELECT 1 -- c\n LOOP NULL; END LOOP;",
            "FOR r IN SELECT 1 LOOP -- c",
        ),
        (
            "CASE x WHEN 1 -- c\n THEN NULL; END CASE;",
            "WHEN 1 THEN -- c",
        ),
        ("RETURN 1 -- c\n ;", "RETURN 1; -- c"),
        (
            "RAISE NOTICE '%', a -- c\n USING HINT = 'h';",
            "RAISE NOTICE '%', a USING HINT = 'h'; -- c",
        ),
    ] {
        let once = format_plpgsql(&format!("BEGIN {statement} END;"), Style::Aweber).unwrap();
        assert!(once.contains(expected), "{expected}:\n{once}");
    }
}

#[test]
fn comment_after_alias_target_keeps_the_target() {
    let once = format_plpgsql(
        "DECLARE a ALIAS FOR $1 /* c */; BEGIN NULL; END;",
        Style::Aweber,
    )
    .unwrap();
    assert!(once.contains("a ALIAS FOR $1; /* c */"), "{once}");
}

/// At the end of a branch, the indentation in the source tells if a comment
/// belongs to that branch or to the next one.
#[test]
fn comment_between_branches_keeps_its_level() {
    let body = "BEGIN
  CASE x
    WHEN 1 THEN
      NULL;
      -- end of the first branch
    WHEN 2 THEN
      NULL;
    -- about the ELSE
    ELSE
      NULL;
  END CASE;
END;";
    assert_eq!(format_plpgsql(body, Style::Aweber).unwrap(), body);
}

/// A comment that the formatter kept does not hide the loss of an earlier
/// comment with the same text.
#[test]
fn equal_comments_stay_with_their_own_statements() {
    let body = "BEGIN
  IF done THEN
    RETURN 1; /* note */
  END IF;
  PERFORM 2 /* note */;
END;";
    let source = body.replace("1; /* note */", "1 /* note */;");
    assert_eq!(format_plpgsql(&source, Style::Aweber).unwrap(), body);
    assert_eq!(format_plpgsql(body, Style::Aweber).unwrap(), body);
}

/// Pairing equal comments took cubic time: this body needed seconds in a
/// release build, and minutes in a debug build.
#[test]
fn many_equal_comments_do_not_take_long() {
    let pair = "  RETURN 1 -- x\n;\n  PERFORM f(1, -- x\n 2);\n";
    let body = format!("BEGIN\n{}END;", pair.repeat(800));
    let start = std::time::Instant::now();
    let once = format_plpgsql(&body, Style::Aweber).unwrap();
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    assert_eq!(once.matches("-- x").count(), 1600);
}
