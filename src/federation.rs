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
const MAX_DESTINATION: usize = 2048;
const DESTINATION: &str = "La URL debe ser una página de la consola de AWS: https://console.aws.amazon.com/… o https://<región>.console.aws.amazon.com/….";
const REJECTED: &str = "AWS rechazó las credenciales temporales para la consola. Prueba el perfil y vuelve a intentar.";

/// Exchanges a profile's temporary credentials for a console sign-in URL that
/// lands on `destination`, or on the console home of `region` without one.
pub fn signin_url(
    credentials: &Credentials,
    region: &str,
    destination: Option<&Url>,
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
    let destination = destination.map_or_else(|| home(region), |url| url.to_string());
    if !valid_destination(&destination) {
        return Err(DESTINATION.into());
    }
    Ok(login_url(&token, &destination))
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

fn home(region: &str) -> String {
    if aws::valid_region(region) {
        format!("https://{region}.console.aws.amazon.com/console/home?region={region}")
    } else {
        GLOBAL_CONSOLE.into()
    }
}

/// Checks a console page someone asked to open, such as a CloudTrail event:
/// HTTPS on `console.aws.amazon.com` or one of its subdomains (a region or a
/// service like `s3`), without credentials or a port. Any path, query and
/// fragment is allowed. Grant Containers applies the same rule.
pub fn console_destination(text: &str) -> Result<Url, String> {
    let url = Url::parse(text.trim()).map_err(|_| DESTINATION)?;
    let host = url.host_str().unwrap_or_default();
    let subdomain = host
        .strip_suffix("console.aws.amazon.com")
        .and_then(|rest| match rest {
            "" => Some(true),
            rest => rest.strip_suffix('.').map(valid_label),
        });
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || subdomain != Some(true)
        || url.as_str().len() > MAX_DESTINATION
    {
        return Err(DESTINATION.into());
    }
    Ok(url)
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn valid_destination(text: &str) -> bool {
    console_destination(text).is_ok_and(|url| url.as_str() == text)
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
        let regional = login_url("tok+en/=", &home("us-east-1"));
        assert_eq!(
            regional,
            "https://signin.aws.amazon.com/federation?Action=login&Issuer=Grant&Destination=https%3A%2F%2Fus-east-1.console.aws.amazon.com%2Fconsole%2Fhome%3Fregion%3Dus-east-1&SigninToken=tok%2Ben%2F%3D"
        );
        assert!(valid_federated(&regional));
        let global = login_url("token", &home(""));
        assert!(global.contains("Destination=https%3A%2F%2Fconsole.aws.amazon.com%2F&"));
        assert!(valid_federated(&global));
        assert_eq!(home("cn-north-1"), GLOBAL_CONSOLE);
        let event = "https://us-east-1.console.aws.amazon.com/cloudtrailv2/home?region=us-east-1#/events/0f1e2d3c-aaaa-bbbb-cccc-111122223333";
        assert!(valid_federated(&login_url("token", event)));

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
            login_url("token", "https://console.aws.amazon.com.evil.test/"),
            login_url("token", "HTTPS://console.aws.amazon.com/"),
            "https://signin.aws.amazon.com/federation?Issuer=Grant&Action=login&Destination=https%3A%2F%2Fconsole.aws.amazon.com%2F&SigninToken=token".into(),
            "https://012345678901.signin.aws.amazon.com/console/".into(),
        ] {
            assert!(!valid_federated(&url), "{url}");
        }
    }

    #[test]
    fn console_pages_are_valid_destinations_and_nothing_else() {
        for url in [
            "https://console.aws.amazon.com/",
            "https://us-east-1.console.aws.amazon.com/cloudtrailv2/home?region=us-east-1#/events/0f1e2d3c-aaaa-bbbb-cccc-111122223333",
            "https://s3.console.aws.amazon.com/s3/buckets/logs?region=eu-west-1",
            "https://eu-west-1.console.aws.amazon.com/cloudwatch/home?region=eu-west-1#logsV2:log-groups",
        ] {
            assert_eq!(console_destination(url).unwrap().as_str(), url);
            assert!(valid_destination(url), "{url}");
        }
        assert_eq!(
            console_destination(" https://console.aws.amazon.com ")
                .unwrap()
                .as_str(),
            "https://console.aws.amazon.com/"
        );
        assert!(!valid_destination("https://console.aws.amazon.com"));
        let long = format!(
            "https://console.aws.amazon.com/{}",
            "a".repeat(MAX_DESTINATION)
        );
        for url in [
            "http://console.aws.amazon.com/",
            "https://evil.test/console.aws.amazon.com/",
            "https://console.aws.amazon.com.evil.test/",
            "https://evilconsole.aws.amazon.com/",
            "https://a.b.console.aws.amazon.com/",
            "https://-x.console.aws.amazon.com/",
            "https://user@console.aws.amazon.com/",
            "https://console.aws.amazon.com:8443/",
            "https://signin.aws.amazon.com/federation",
            "https://console.amazonaws.cn/",
            "javascript:alert(1)",
            "not a url",
            long.as_str(),
        ] {
            assert!(console_destination(url).is_err(), "{url}");
        }
    }
}
