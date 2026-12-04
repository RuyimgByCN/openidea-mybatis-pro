use openidea_plugin::ConsoleRule;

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
}
