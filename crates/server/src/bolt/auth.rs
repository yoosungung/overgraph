use boltr::server::{AuthCredentials, AuthInfo, AuthValidator};

pub struct NoAuth;

#[async_trait::async_trait]
impl AuthValidator for NoAuth {
    async fn validate(
        &self,
        credentials: &AuthCredentials,
    ) -> Result<AuthInfo, boltr::error::BoltError> {
        Ok(AuthInfo {
            principal: credentials
                .principal
                .clone()
                .unwrap_or_else(|| "anonymous".into()),
            credentials_expired: false,
        })
    }
}
