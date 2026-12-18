//! Console sign-in through the AWS federation endpoint, as Granted does it.
//!
//! AWS CLI resolves the temporary credentials; `/usr/bin/curl` exchanges them
//! for a sign-in token. Every secret travels through curl's stdin config, so
//! none of it appears in a process's arguments.
use std::{process::Command, time::Duration};

use serde::Deserialize;
use url::{Url, form_urlencoded};

use crate::{
    aws::{self, Credentials},
    process::{Cancellation, run},
};

const ENDPOINT: &str = "https://signin.aws.amazon.com/federation";
const ISSUER: &str = "Grant";
const CURL: &str = "/usr/bin/curl";
const GLOBAL_CONSOLE: &str = "https://console.aws.amazon.com/";
const NETWORK: &str = "No se pudo contactar el inicio de sesión de AWS. Comprueba la red o el proxy y vuelve a intentar.";
const REJECTED: &str = "AWS rechazó las credenciales temporales para la consola. Prueba el perfil y vuelve a intentar.";

/// Exchanges a profile's temporary credentials for a console sign-in URL.
pub fn signin_url(
    credentials: &Credentials,
    region: &str,
    cancel: &Cancellation,
) -> Result<String, String> {
    let config = curl_config(credentials).ok_or(REJECTED)?;
    let mut command = Command::new(CURL);
    // -q must come first: it keeps ~/.curlrc out of the request.
    command.args([
        "-q",
        "--silent",
        "--proto",
        "=https",
        "--max-time",
        "15",
        "--config",
        "-",
    ]);
    let output = run(
        command,
        Some(&config),
        Duration::from_secs(20),
        cancel,
        |_, _| Ok(()),
    )
    .map_err(|error| match error {
        aws::Error::Cancelled | aws::Error::Timeout => error.to_string(),
        _ => NETWORK.into(),
    })?;
    let token = signin_token(&output.stdout)?;
    Ok(login_url(&token, &destination(region)))
}

fn curl_config(credentials: &Credentials) -> Option<String> {
    for value in [
        &credentials.access_key_id,
        &credentials.secret_access_key,
        &credentials.session_token,
    ] {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
            return None;
        }
    }
    let session = serde_json::json!({
        "sessionId": credentials.access_key_id,
        "sessionKey": credentials.secret_access_key,
        "sessionToken": credentials.session_token,
    })
    .to_string();
    Some(format!(
        "url = {}\nget\ndata-urlencode = {}\ndata-urlencode = {}\nwrite-out = {}\n",
        quote(ENDPOINT),
        quote("Action=getSigninToken"),
        quote(&format!("Session={session}")),
        quote("\\n%{http_code}"),
    ))
}

/// Quotes a value for a curl config file, where `\` and `"` are escapes.
fn quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for char in value.chars() {
        if matches!(char, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(char);
    }
    quoted.push('"');
    quoted
}

#[derive(Deserialize)]
struct Response {
    #[serde(rename = "SigninToken")]
    signin_token: String,
}

/// Reads curl's output: the response body, then a line with the HTTP status.
fn signin_token(output: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(output).map_err(|_| NETWORK)?;
    let (body, status) = text.rsplit_once('\n').ok_or(NETWORK)?;
    match status.trim() {
        "200" => {}
        status if status.starts_with('4') => return Err(REJECTED.into()),
        _ => return Err(NETWORK.into()),
    }
    let response: Response = serde_json::from_str(body).map_err(|_| NETWORK)?;
    valid_token(&response.signin_token)
        .then_some(response.signin_token)
        .ok_or_else(|| NETWORK.into())
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 8192 && token.bytes().all(|byte| byte.is_ascii_graphic())
}

fn destination(region: &str) -> String {
    if aws::valid_region(region) {
        format!("https://{region}.console.aws.amazon.com/console/home?region={region}")
    } else {
        GLOBAL_CONSOLE.into()
    }
}

fn valid_destination(text: &str) -> bool {
    text == GLOBAL_CONSOLE
        || text
            .strip_prefix("https://")
            .and_then(|rest| rest.split_once(".console.aws.amazon.com/console/home?region="))
            .is_some_and(|(host, query)| host == query && aws::valid_region(host))
}

fn login_url(token: &str, destination: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("Action", "login")
        .append_pair("Issuer", ISSUER)
        .append_pair("Destination", destination)
        .append_pair("SigninToken", token)
        .finish();
    format!("{ENDPOINT}?{query}")
}

/// Accepts only the canonical sign-in URL that `signin_url` builds.
pub fn valid_federated(text: &str) -> bool {
    let Ok(url) = Url::parse(text) else {
        return false;
    };
    if url.scheme() != "https"
        || url.host_str() != Some("signin.aws.amazon.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
        || url.path() != "/federation"
    {
        return false;
    }
    let pairs: Vec<_> = url.query_pairs().collect();
    match pairs.as_slice() {
        [
            (action, login),
            (issuer, grant),
            (dest, destination),
            (token, value),
        ] if action == "Action"
            && login == "login"
            && issuer == "Issuer"
            && grant == ISSUER
            && dest == "Destination"
            && token == "SigninToken"
            && valid_destination(destination)
            && valid_token(value) =>
        {
            login_url(value, destination) == text
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials(secret: &str) -> Credentials {
        Credentials {
            access_key_id: "ASIAFIXTURE".into(),
            secret_access_key: secret.into(),
            session_token: "IQoJb3JpZ2luX2VjE/+==".into(),
            expiration: None,
        }
    }

    #[test]
    fn curl_config_keeps_secrets_quoted_for_stdin() {
        let config = curl_config(&credentials("se/cr+et")).unwrap();
        assert!(config.starts_with("url = \"https://signin.aws.amazon.com/federation\"\nget\n"));
        assert!(config.contains(
            r#"data-urlencode = "Session={\"sessionId\":\"ASIAFIXTURE\",\"sessionKey\":\"se/cr+et\",\"sessionToken\":\"IQoJb3JpZ2luX2VjE/+==\"}""#
        ));
        assert!(config.ends_with("write-out = \"\\\\n%{http_code}\"\n"));
        assert!(curl_config(&credentials("line\nbreak")).is_none());
        assert!(curl_config(&credentials("")).is_none());
        assert_eq!(quote(r#"a"b\c"#), r#""a\"b\\c""#);
    }

    #[test]
    fn the_signin_token_needs_a_successful_status_and_body() {
        assert_eq!(
            signin_token(b"{\"SigninToken\":\"abc-DEF_123\"}\n200").unwrap(),
            "abc-DEF_123"
        );
        assert_eq!(signin_token(b"denied\n400").unwrap_err(), REJECTED);
        for output in [
            &b"\n000"[..],
            b"{\"SigninToken\":\"\"}\n200",
            b"{\"Other\":\"x\"}\n200",
            b"{\"SigninToken\":\"abc\"}",
            b"oops\n200",
        ] {
            assert_eq!(signin_token(output).unwrap_err(), NETWORK);
        }
    }

    #[test]
    fn only_the_canonical_login_url_is_valid() {
        let regional = login_url("tok+en/=", &destination("us-east-1"));
        assert_eq!(
            regional,
            "https://signin.aws.amazon.com/federation?Action=login&Issuer=Grant&Destination=https%3A%2F%2Fus-east-1.console.aws.amazon.com%2Fconsole%2Fhome%3Fregion%3Dus-east-1&SigninToken=tok%2Ben%2F%3D"
        );
        assert!(valid_federated(&regional));
        let global = login_url("token", &destination(""));
        assert!(global.contains("Destination=https%3A%2F%2Fconsole.aws.amazon.com%2F&"));
        assert!(valid_federated(&global));
        assert_eq!(destination("cn-north-1"), GLOBAL_CONSOLE);

        for url in [
            global.replace("https://", "http://"),
            global.replace("signin.aws.amazon.com", "signin.aws.amazon.com.evil.test"),
            global.replace("signin.aws.amazon.com", "user@signin.aws.amazon.com"),
            global.replace("signin.aws.amazon.com", "signin.aws.amazon.com:443"),
            global.replace("/federation", "/federation/"),
            global.replace("Issuer=Grant", "Issuer=Other"),
            global.replace("Action=login", "Action=getSigninToken"),
            format!("{global}#fragment"),
            format!("{global}&Extra=1"),
            global.replace("SigninToken=token", "SigninToken="),
            login_url("token", "https://evil.test/"),
            login_url("token", "https://us-east-1.console.aws.amazon.com/console/home?region=eu-west-1"),
            "https://signin.aws.amazon.com/federation?Issuer=Grant&Action=login&Destination=https%3A%2F%2Fconsole.aws.amazon.com%2F&SigninToken=token".into(),
            "https://012345678901.signin.aws.amazon.com/console/".into(),
        ] {
            assert!(!valid_federated(&url), "{url}");
        }
    }
}
