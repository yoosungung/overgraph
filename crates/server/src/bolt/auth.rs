use boltr::server::{AuthCredentials, AuthInfo, AuthValidator};

#[derive(Clone)]
pub struct TokenAuth {
    pub query_tokens: Vec<String>,
    pub admin_tokens: Vec<String>,
    pub allow_no_auth: bool,
}

#[async_trait::async_trait]
impl AuthValidator for TokenAuth {
    async fn validate(
        &self,
        credentials: &AuthCredentials,
    ) -> Result<AuthInfo, boltr::error::BoltError> {
        if self.allow_no_auth && self.query_tokens.is_empty() && self.admin_tokens.is_empty() {
            return Ok(AuthInfo {
                principal: credentials
                    .principal
                    .clone()
                    .unwrap_or_else(|| "anonymous".into()),
                credentials_expired: false,
            });
        }
        let presented = credentials.credentials.as_deref().unwrap_or("");
        if token_matches(&self.query_tokens, presented)
            || token_matches(&self.admin_tokens, presented)
        {
            return Ok(AuthInfo {
                principal: credentials
                    .principal
                    .clone()
                    .unwrap_or_else(|| "query".into()),
                credentials_expired: false,
            });
        }
        Err(boltr::error::BoltError::Authentication(
            "invalid credentials".into(),
        ))
    }
}

fn token_matches(tokens: &[String], presented: &str) -> bool {
    let mut ok = false;
    for token in tokens {
        ok |= token == presented;
    }
    ok && !presented.is_empty()
}
