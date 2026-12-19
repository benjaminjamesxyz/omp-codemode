// Code Mode MCP server for omp.
// Copyright (C) 2026 Benjamin James
//
// This program is free software; you can redistribute it and/or modify it
// under the terms of the GNU General Public License version 2 as published by
// the Free Software Foundation.
//
// This program is distributed in the hope that it will be useful, but WITHOUT
// ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or
// FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for
// more details.
//
// You should have received a copy of the GNU General Public License along
// with this program. If not, see <https://www.gnu.org/licenses/>.
/// JavaScript keywords and globals that must not be used as sandbox global names.
const RESERVED: &[&str] = &[
    // Keywords
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    // Globals defined by the sandbox or available in QuickJS
    "Array",
    "BigInt",
    "Boolean",
    "Date",
    "Error",
    "Function",
    "Infinity",
    "JSON",
    "Map",
    "Math",
    "NaN",
    "Number",
    "Object",
    "Promise",
    "Proxy",
    "Reflect",
    "RegExp",
    "Set",
    "String",
    "Symbol",
    "WeakMap",
    "WeakSet",
    "clearTimeout",
    "console",
    "decodeURI",
    "decodeURIComponent",
    "describe",
    "encodeURI",
    "encodeURIComponent",
    "eval",
    "globalThis",
    "isFinite",
    "isNaN",
    "list",
    "namespaces",
    "parseFloat",
    "parseInt",
    "print",
    "read",
    "search",
    "setTimeout",
    "sh",
    "tool",
    "undefined",
    "write",
];

/// Turns a server or tool name into a safe JavaScript identifier.
///
/// `github` stays `github`, `list-pull.requests` becomes `list_pull_requests`,
/// `3d-render` becomes `_3d_render`, and `delete` becomes `delete_`.
pub fn js_identifier(name: &str) -> String {
    let mut out = String::new();
    let mut previous_invalid = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
            out.push(ch);
            previous_invalid = false;
        } else if !previous_invalid {
            out.push('_');
            previous_invalid = true;
        }
    }
    if out.is_empty() {
        out.push_str("tool");
    }
    if out.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if RESERVED.contains(&out.as_str()) || out.starts_with("__omp_") || out.starts_with("__") {
        out.push('_');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::js_identifier;

    #[test]
    fn keeps_plain_names() {
        assert_eq!(js_identifier("github"), "github");
        assert_eq!(js_identifier("listNotes"), "listNotes");
    }

    #[test]
    fn replaces_separators_and_invalid_chars() {
        assert_eq!(js_identifier("list-pull.requests"), "list_pull_requests");
        assert_eq!(js_identifier("mcp__github__search"), "mcp__github__search");
    }

    #[test]
    fn prefixes_leading_digits() {
        assert_eq!(js_identifier("3d-render"), "_3d_render");
    }

    #[test]
    fn suffixes_reserved_names() {
        assert_eq!(js_identifier("delete"), "delete_");
        assert_eq!(js_identifier("sh"), "sh_");
    }

    #[test]
    fn handles_empty_names() {
        assert_eq!(js_identifier(""), "tool_");
        assert_eq!(js_identifier("---"), "_");
    }
}
