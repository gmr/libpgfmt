/// PL/pgSQL formatting.
use crate::node_helpers::NodeExt;
use tree_sitter::Node;

use super::Formatter;
use super::lexical;

impl<'a> Formatter<'a> {
    /// Format a PL/pgSQL block.
    pub(crate) fn format_plpgsql_block(&self, node: Node<'a>, indent_level: usize) -> String {
        let indent = "  ".repeat(indent_level);
        let mut lines = Vec::new();

        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                // `<<label>>`, which EXIT, CONTINUE and qualified references
                // name; dropping it left them naming nothing -- see
                // https://github.com/gmr/libpgfmt/issues/69.
                "block_label" => {
                    lines.push(format!("{indent}{}", self.text(child).trim()));
                }
                "decl_sect" => {
                    lines.push(format!("{indent}{}", self.kw("DECLARE")));
                    self.format_decl_sect(child, indent_level + 1, &mut lines);
                }
                "kw_begin" => {
                    lines.push(format!("{indent}{}", self.kw("BEGIN")));
                }
                "proc_sect" => {
                    self.format_proc_sect(child, indent_level + 1, &mut lines);
                }
                "exception_sect" => {
                    lines.push(format!("{indent}{}", self.kw("EXCEPTION")));
                    self.format_exception_sect(child, indent_level + 1, &mut lines);
                }
                "kw_end" => {
                    lines.push(format!("{indent}{}", self.kw("END")));
                }
                // `END label`.
                "end_label" => {
                    if let Some(last) = lines.last_mut() {
                        last.push(' ');
                        last.push_str(self.text(child).trim());
                    }
                }
                _ => {}
            }
        }

        lines.join("\n")
    }

    /// The text of an expression without the comments after it. Those would
    /// comment out whatever the caller writes on the same line, and
    /// `Formatter::restore_comments` puts them back.
    fn expr_text(&self, node: Node<'a>) -> &'a str {
        lexical::trim_comments_end(self.text(node))
    }

    fn format_decl_sect(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "decl_stmt" {
                self.format_decl_stmt(child, indent_level, lines);
            }
        }
    }

    fn format_decl_stmt(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        if let Some(decl) = node.find_child("decl_statement") {
            let var_name = decl
                .find_child("decl_varname")
                .map(|n| self.text(n).trim().to_string())
                .unwrap_or_default();

            // Alias declaration: name ALIAS FOR target ;
            if decl.has_child("kw_alias") {
                let target = decl
                    .named_children(&mut decl.walk())
                    .last()
                    .map(|n| self.text(n).trim().to_string())
                    .unwrap_or_default();
                lines.push(format!(
                    "{indent}{var_name} {} {} {target};",
                    self.kw("ALIAS"),
                    self.kw("FOR")
                ));
                return;
            }

            // Cursor declaration: name [[NO] SCROLL] CURSOR [(args)] FOR|IS
            // query. Rendered as written after the name; the variable path
            // below knows none of it and dropped the query.
            if decl.has_child("kw_cursor") {
                let rest_start = decl
                    .find_child("decl_varname")
                    .map_or(decl.start_byte(), |n| n.end_byte());
                let mut rest = lexical::collapse_whitespace(
                    self.source[rest_start..decl.end_byte()].trim_end_matches(';'),
                );
                if lexical::ends_in_line_comment(&rest) {
                    rest.push('\n');
                }
                lines.push(format!("{indent}{var_name} {rest};"));
                return;
            }

            let mut parts = vec![var_name];

            // Constant?
            if decl.has_child("kw_constant") {
                parts.push(self.kw("CONSTANT"));
            }

            // Data type.
            if let Some(dt) = decl.find_child("decl_datatype") {
                let type_text = self.text(dt).trim().to_string();
                parts.push(type_text);
            }

            // Collation.
            if let Some(coll) = decl.find_child("decl_collate") {
                let coll_text = self.text(coll).trim().to_string();
                parts.push(coll_text);
            }

            // NOT NULL.
            if decl.has_child("kw_not") {
                parts.push(format!("{} {}", self.kw("NOT"), self.kw("NULL")));
            }

            // Default value.
            if let Some(defval) = decl.find_child("decl_defval") {
                let def_text = self.expr_text(defval).to_string();
                parts.push(def_text);
            }

            lines.push(format!("{indent}{};", parts.join(" ")));
        }
    }

    fn format_proc_sect(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "proc_stmt" {
                self.format_proc_stmt(child, indent_level, lines);
            }
        }
    }

    fn format_proc_stmt(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "stmt_if" => self.format_stmt_if(child, indent_level, lines),
                "stmt_loop" | "stmt_while" => self.format_stmt_loop(child, indent_level, lines),
                "stmt_for" => self.format_stmt_for(child, indent_level, lines),
                "stmt_foreach_a" => self.format_stmt_foreach(child, indent_level, lines),
                "stmt_case" => self.format_stmt_case(child, indent_level, lines),
                "stmt_return" => {
                    let mut parts = vec![self.kw("RETURN")];
                    // RETURN NEXT [expr] / RETURN QUERY [EXECUTE] ...
                    if child.has_child("kw_next") {
                        parts.push(self.kw("NEXT"));
                    } else if child.has_child("kw_query") {
                        parts.push(self.kw("QUERY"));
                        if child.has_child("kw_execute") {
                            parts.push(self.kw("EXECUTE"));
                        }
                    }
                    let expr = child
                        .find_child("sql_expression")
                        .map(|n| self.expr_text(n))
                        .unwrap_or("");
                    if !expr.is_empty() {
                        parts.push(expr.to_string());
                    }
                    // RETURN QUERY EXECUTE ... USING expr, ...
                    if child.has_child("kw_using") {
                        let args: Vec<_> = child
                            .named_children_vec()
                            .into_iter()
                            .filter(|c| c.kind() == "sql_expression")
                            .skip(1)
                            .map(|c| self.expr_text(c))
                            .collect();
                        parts.push(format!("{} {}", self.kw("USING"), args.join(", ")));
                    }
                    lines.push(format!("{indent}{};", parts.join(" ")));
                }
                "stmt_raise" => self.format_stmt_raise(child, indent_level, lines),
                "stmt_null" => {
                    lines.push(format!("{indent}{};", self.kw("NULL")));
                }
                // Statements whose source text is passed through with indentation.
                "stmt_assign" | "stmt_execsql" | "stmt_perform" | "stmt_call"
                | "stmt_dynexecute" | "stmt_exit" | "stmt_continue" | "stmt_open"
                | "stmt_close" | "stmt_fetch" | "stmt_move" | "stmt_commit" | "stmt_rollback"
                | "stmt_assert" => {
                    let text = self.text(child).trim();
                    lines.push(format!("{indent}{text}"));
                }
                // A nested block is a statement and ends with `;`, which
                // format_plpgsql_block leaves to its caller. Without it the
                // next statement read as the block's end label -- see
                // https://github.com/gmr/libpgfmt/issues/70.
                "pl_block" => {
                    let block_text = self.format_plpgsql_block(child, indent_level);
                    lines.push(format!("{block_text};"));
                }
                _ => {
                    let text = self.text(child).trim();
                    if !text.is_empty() {
                        lines.push(format!("{indent}{text}"));
                    }
                }
            }
        }
    }

    fn format_stmt_if(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        let inner_indent_level = indent_level + 1;

        let mut cursor = node.walk();
        let children: Vec<_> = node.named_children(&mut cursor).collect();

        let mut i = 0;
        while i < children.len() {
            let child = children[i];
            match child.kind() {
                "kw_if" => {
                    if i == 0 {
                        // Opening IF.
                        let cond = children
                            .get(i + 1)
                            .filter(|c| c.kind() == "sql_expression")
                            .map(|c| self.expr_text(*c))
                            .unwrap_or("");
                        lines.push(format!(
                            "{indent}{} {cond} {}",
                            self.kw("IF"),
                            self.kw("THEN")
                        ));
                        i += 3; // skip cond and THEN
                    } else {
                        i += 1; // closing IF (END IF)
                    }
                }
                "sql_expression" => {
                    i += 1; // handled with IF/ELSIF
                }
                "kw_then" => {
                    i += 1; // handled with IF/ELSIF
                }
                "proc_sect" => {
                    self.format_proc_sect(child, inner_indent_level, lines);
                    i += 1;
                }
                "elsif_clause" => {
                    self.format_elsif_clause(child, indent_level, lines);
                    i += 1;
                }
                "else_clause" => {
                    lines.push(format!("{indent}{}", self.kw("ELSE")));
                    if let Some(proc) = child.find_child("proc_sect") {
                        self.format_proc_sect(proc, inner_indent_level, lines);
                    }
                    i += 1;
                }
                "kw_end" => {
                    i += 1; // END IF handled below
                }
                _ => {
                    i += 1;
                }
            }
        }
        lines.push(format!("{indent}{} {};", self.kw("END"), self.kw("IF")));
    }

    fn format_elsif_clause(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        let inner_indent_level = indent_level + 1;

        let cond = node
            .find_child("sql_expression")
            .map(|n| self.expr_text(n))
            .unwrap_or("");
        lines.push(format!(
            "{indent}{} {cond} {}",
            self.kw("ELSIF"),
            self.kw("THEN")
        ));

        if let Some(proc) = node.find_child("proc_sect") {
            self.format_proc_sect(proc, inner_indent_level, lines);
        }
    }

    /// The `<<label>>` of a loop, which EXIT, CONTINUE and END LOOP name.
    fn format_loop_label(&self, node: Node<'a>, indent: &str, lines: &mut Vec<String>) {
        if let Some(label) = node.find_child("loop_label") {
            lines.push(format!("{indent}{}", self.text(label).trim()));
        }
    }

    /// The statements of a loop and its `END LOOP [label];`.
    fn format_loop_body(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        let body = node.find_child("loop_body");
        if let Some(proc) = body.and_then(|b| b.find_child("proc_sect")) {
            self.format_proc_sect(proc, indent_level + 1, lines);
        }
        let label = body
            .and_then(|b| b.find_child("any_identifier"))
            .map(|n| format!(" {}", self.text(n).trim()))
            .unwrap_or_default();
        lines.push(format!("{indent}{}{label};", self.kw_pair("END", "LOOP")));
    }

    fn format_stmt_loop(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        self.format_loop_label(node, &indent, lines);

        // WHILE condition or just LOOP.
        if node.kind() == "stmt_while" {
            let cond = node
                .find_child("sql_expression")
                .map(|n| self.expr_text(n))
                .unwrap_or("");
            lines.push(format!(
                "{indent}{} {cond} {}",
                self.kw("WHILE"),
                self.kw("LOOP")
            ));
        } else {
            lines.push(format!("{indent}{}", self.kw("LOOP")));
        }

        self.format_loop_body(node, indent_level, lines);
    }

    fn format_stmt_for(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        self.format_loop_label(node, &indent, lines);

        let var = node
            .find_child("for_variable")
            .map(|n| self.text(n).trim())
            .unwrap_or("");

        // The IN clause is one of the for_* variants (integer range, query,
        // cursor, or dynamic EXECUTE). Each ends with a nested LOOP keyword, so
        // take the variant's text up to that keyword.
        let mut cursor2 = node.walk();
        let in_clause = node
            .named_children(&mut cursor2)
            .find(|c| {
                matches!(
                    c.kind(),
                    "for_integer_range" | "for_query" | "for_cursor" | "for_dynamic"
                )
            })
            .map(|variant| match variant.find_child("kw_loop") {
                Some(loop_kw) => lexical::trim_comments_end(
                    &self.source[variant.start_byte()..loop_kw.start_byte()],
                ),
                None => self.expr_text(variant),
            })
            .unwrap_or_default();

        let for_kw = self.kw("FOR");
        let in_kw = self.kw("IN");
        let loop_kw = self.kw("LOOP");
        lines.push(format!(
            "{indent}{for_kw} {var} {in_kw} {in_clause} {loop_kw}"
        ));

        self.format_loop_body(node, indent_level, lines);
    }

    fn format_stmt_foreach(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        // FOREACH ... SLICE ... IN ARRAY ... LOOP ... END LOOP
        let text = self.text(node);
        lines.push(format!("{indent}{text}"));
    }

    fn format_stmt_case(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        let inner_indent_level = indent_level + 1;
        let inner_indent = "  ".repeat(inner_indent_level);

        let expr = node
            .find_child("sql_expression")
            .map(|n| self.expr_text(n))
            .unwrap_or("");
        lines.push(format!("{indent}{} {expr}", self.kw("CASE")));

        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "case_when" {
                let when_expr = child
                    .find_child("sql_expression")
                    .map(|n| self.expr_text(n))
                    .unwrap_or("");
                lines.push(format!(
                    "{inner_indent}{} {when_expr} {}",
                    self.kw("WHEN"),
                    self.kw("THEN")
                ));
                if let Some(proc) = child.find_child("proc_sect") {
                    self.format_proc_sect(proc, inner_indent_level + 1, lines);
                }
            } else if child.kind() == "kw_else" {
                lines.push(format!("{inner_indent}{}", self.kw("ELSE")));
            } else if child.kind() == "proc_sect" {
                // The ELSE branch: unlike IF, CASE has no `else_clause` node.
                self.format_proc_sect(child, inner_indent_level + 1, lines);
            }
        }

        lines.push(format!("{indent}{} {};", self.kw("END"), self.kw("CASE")));
    }

    fn format_stmt_raise(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        let mut parts = vec![self.kw("RAISE")];

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.is_named() {
                match child.kind() {
                    "kw_raise" => {} // already handled
                    "raise_level" => {
                        let level = self.text(child).trim();
                        parts.push(self.kw(level));
                    }
                    // A format string, a condition name, or SQLSTATE and its
                    // code.
                    "string_literal" | "any_identifier" => {
                        parts.push(self.text(child).trim().to_string());
                    }
                    "kw_sqlstate" => {
                        parts.push(self.kw("SQLSTATE"));
                    }
                    "sql_expression" => {
                        parts.push(self.expr_text(child).to_string());
                    }
                    "kw_using" => {
                        parts.push(self.kw("USING"));
                    }
                    "raise_option" => {
                        parts.push(self.format_raise_option(child));
                    }
                    _ => {}
                }
            } else {
                let text = self.text(child).trim();
                if text == "," {
                    // Append comma to the previous part instead of adding a separate token.
                    if let Some(last) = parts.last_mut() {
                        last.push(',');
                    }
                }
            }
        }

        lines.push(format!("{indent}{};", parts.join(" ")));
    }

    // Formats a single `RAISE ... USING` option as `KEYWORD = expression`.
    fn format_raise_option(&self, node: Node<'a>) -> String {
        let mut cursor = node.walk();
        let mut opt_kw = String::new();
        let mut opt_expr = String::new();
        for c in node.named_children(&mut cursor) {
            if c.kind().starts_with("kw_") {
                opt_kw = self.kw(self.text(c).trim());
            } else if c.kind() == "sql_expression" {
                opt_expr = self.expr_text(c).to_string();
            }
        }
        format!("{opt_kw} = {opt_expr}")
    }

    fn format_exception_sect(&self, node: Node<'a>, indent_level: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(indent_level);
        let mut cursor = node.walk();
        // Each handler is wrapped in a `proc_exception` node containing the
        // WHEN conditions and the handler body (`proc_sect`).
        for child in node.named_children(&mut cursor) {
            if child.kind() != "proc_exception" {
                continue;
            }
            if let Some(conds) = child.find_child("proc_conditions") {
                let cond_text = self.expr_text(conds);
                lines.push(format!(
                    "{indent}{} {cond_text} {}",
                    self.kw("WHEN"),
                    self.kw("THEN")
                ));
            }
            if let Some(proc) = child.find_child("proc_sect") {
                self.format_proc_sect(proc, indent_level + 1, lines);
            }
        }
    }
}
