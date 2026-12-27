use crate::error::TargetError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    Postgres,
}

impl Dialect {
    pub fn quote_ident(self, name: &str) -> Result<String, TargetError> {
        if name.is_empty()
            || name.contains('"')
            || name.contains('`')
            || name.contains(';')
            || name.chars().any(|c| c.is_control())
        {
            return Err(TargetError::validation(format!(
                "invalid physical identifier {name:?}"
            )));
        }
        Ok(format!("\"{name}\""))
    }

    pub fn qualify_table(self, schema: &str, table: &str) -> Result<String, TargetError> {
        match self {
            Self::Sqlite => {
                if schema != "main" {
                    return Err(TargetError::validation(format!(
                        "sqlite table schema must be \"main\", got {schema}"
                    )));
                }
                self.quote_ident(table)
            }
            Self::Postgres => Ok(format!(
                "{}.{}",
                self.quote_ident(schema)?,
                self.quote_ident(table)?
            )),
        }
    }

    pub fn placeholder(self, n: usize) -> String {
        match self {
            Self::Sqlite => "?".into(),
            Self::Postgres => format!("${n}"),
        }
    }
}
