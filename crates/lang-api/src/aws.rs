//! Keys for Amazon Bedrock, made from an AWS login.

use std::time::{Duration, SystemTime};

use aws_config::Region;
use aws_config::default_provider::credentials::DefaultCredentialsChain;
use aws_credential_types::Credentials;
use aws_credential_types::provider::ProvideCredentials;
use aws_credential_types::provider::error::CredentialsError;
use aws_sigv4::http_request::{SignableBody, SignableRequest, SignatureLocation, SigningSettings, sign};
use aws_sigv4::sign::v4;
use base64::Engine as _;
use tokio::sync::{Mutex, OnceCell};

use crate::auth::Failure;

/// The longest that AWS lets a key last.
const LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);
/// A login without an end, such as an access key, is still looked up again, in case it was replaced.
const KEEP: Duration = Duration::from_secs(60 * 60);
/// A key is replaced this long before its login ends, so that a request can still finish.
const MARGIN: Duration = Duration::from_secs(5 * 60);

pub(crate) struct Login {
    region: String,
    chain: OnceCell<DefaultCredentialsChain>,
    /// The last key, and when to replace it.
    key: Mutex<Option<(String, SystemTime)>>,
}

impl Login {
    pub(crate) fn new(region: String) -> Self {
        Self {
            region,
            chain: OnceCell::new(),
            key: Mutex::new(None),
        }
    }

    pub(crate) async fn key(&self) -> Result<String, Failure> {
        // Held while a key is made, so that requests at the same time share it.
        let mut kept = self.key.lock().await;
        let now = SystemTime::now();
        if let Some((key, until)) = &*kept
            && now < *until
        {
            return Ok(key.clone());
        }
        let region = Region::new(self.region.clone());
        let chain = self
            .chain
            .get_or_init(|| DefaultCredentialsChain::builder().region(region).build())
            .await;
        let login = chain.provide_credentials().await.map_err(|error| match error {
            // Its own words speak of a provider that is not enabled.
            CredentialsError::CredentialsNotLoaded(_) => "no AWS login was found".into(),
            error => Failure::from(error),
        })?;
        let key = key(&login, &self.region, now)?;
        let mut until = now + KEEP;
        if let Some(end) = login.expiry() {
            until = until.min(end - MARGIN);
        }
        *kept = Some((key.clone(), until));
        Ok(key)
    }
}

/// A short-lived key is the signed address of a request that is never sent, as AWS's own token
/// generators make it.
fn key(login: &Credentials, region: &str, now: SystemTime) -> Result<String, Failure> {
    const HOST: &str = "bedrock.amazonaws.com";
    let mut url = reqwest::Url::parse(&format!("https://{HOST}/?Action=CallWithBearerToken"))?;

    let mut settings = SigningSettings::default();
    settings.signature_location = SignatureLocation::QueryParams;
    settings.expires_in = Some(LIFETIME);
    let identity = login.clone().into();
    let params = v4::SigningParams::builder()
        .identity(&identity)
        .region(region)
        .name("bedrock")
        .time(now)
        .settings(settings)
        .build()?
        .into();
    let request = SignableRequest::new(
        "POST",
        url.as_str(),
        std::iter::once(("host", HOST)),
        SignableBody::Bytes(b""),
    )?;
    let (signed, _) = sign(request, &params)?.into_parts();
    url.query_pairs_mut().extend_pairs(signed.params());

    let address = format!("{}&Version=1", url.as_str().trim_start_matches("https://"));
    let address = base64::engine::general_purpose::STANDARD.encode(address);
    Ok(format!("bedrock-api-key-{address}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_holds_an_address_signed_by_the_login() {
        let login = Credentials::new(
            "AKIDEXAMPLE",
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            Some("token/with+signs==".to_owned()),
            None,
            "test",
        );
        let start_of_2027 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_761_600);

        let key = key(&login, "us-east-1", start_of_2027).unwrap();

        let address = key.strip_prefix("bedrock-api-key-").unwrap();
        let address = base64::engine::general_purpose::STANDARD.decode(address).unwrap();
        let address = String::from_utf8(address).unwrap();
        assert!(address.starts_with("bedrock.amazonaws.com/?Action=CallWithBearerToken&"));
        assert!(address.ends_with("&Version=1"));
        for part in [
            "X-Amz-Credential=AKIDEXAMPLE%2F20270101%2Fus-east-1%2Fbedrock%2Faws4_request",
            "X-Amz-Expires=43200",
            "X-Amz-Security-Token=token%2Fwith%2Bsigns%3D%3D",
            // Worked out apart from this code, from AWS's description of the signature.
            "X-Amz-Signature=2119f8eb22c2c0af645b5a73c7b6d628e8f1308a6c9eb45e445e364f8970b3e4",
        ] {
            assert!(address.contains(part), "{part} is not in {address}");
        }
    }
}
