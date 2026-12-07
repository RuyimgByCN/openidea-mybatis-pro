use openidea_plugin::{ConsoleLinkRule, ConsoleRule};

/// Linear-time API 1.12 console highlight rules for MyBatis / MyBatis-Plus / Druid SQL logs.
pub fn mybatis_console_rules() -> Vec<ConsoleRule> {
    vec![
        ConsoleRule::new(r"==>\s+Preparing:\s+")
            .foreground("bright-cyan")
            .style("bold"),
        ConsoleRule::new(r"==>\s*Parameters:\s*")
            .foreground("bright-yellow")
            .style("bold"),
        ConsoleRule::new(r"<==\s+Columns:\s*")
            .foreground("blue"),
        ConsoleRule::new(r"<==\s+Row:\s*")
            .foreground("white")
            .style("dim"),
        ConsoleRule::new(r"<==\s+(Total|Updates):\s*[0-9]+")
            .foreground("bright-green")
            .style("bold"),
        ConsoleRule::new(r"\b(BindingException|PersistenceException|TooManyResultsException|MyBatisSystemException)\b")
            .foreground("bright-red")
            .style("bold")
            .whole_line(),
    ]
}

/// Linear-time API 1.21 clickable console link rules (`ui.set-console-links`) for SQL Log restoration & statement jump.
pub fn mybatis_console_link_rules() -> Vec<ConsoleLinkRule> {
    vec![
        ConsoleLinkRule::new(r"==>\s+Preparing:\s+[^\r\n]{1,240}", "console-link-restore-sql")
            .tooltip("Restore executable MyBatis SQL in SQL Log panel")
            .foreground("bright-cyan")
            .style("underline"),
        ConsoleLinkRule::new(
            r"\b(?:[a-z][a-z0-9_]*\.){2,}[A-Z][A-Za-z0-9_]*Mapper\.[a-zA-Z_][A-Za-z0-9_]*\b",
            "console-link-jump-statement",
        )
        .tooltip("Jump to MyBatis Mapper / XML statement")
        .foreground("bright-blue")
        .style("underline"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_rules_are_valid() {
        let rules = mybatis_console_rules();
        assert!(!rules.is_empty());
        for r in &rules {
            assert!(!r.pattern.contains("(?"));
        }
    }

    #[test]
    fn console_link_rules_are_valid() {
        let links = mybatis_console_link_rules();
        assert_eq!(links.len(), 2);
        for l in &links {
            assert!(!l.pattern.contains("(?="));
            assert!(!l.pattern.contains("(?!"));
            assert!(!l.pattern.contains("(?<"));
            assert!(!l.command.is_empty());
        }
    }
}
