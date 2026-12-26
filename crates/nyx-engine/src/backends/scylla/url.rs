use crate::error::{DbError, Result};

#[derive(Debug)]
pub struct ScyllaUrl {
    pub hosts: Vec<String>,
    pub credentials: Option<Credentials>,
    pub keyspace: String,
    pub uses_tls: bool,
    pub replication_factor: u32,
}

pub struct Credentials {
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Credentials").field("user", &self.user).finish_non_exhaustive()
    }
}

impl ScyllaUrl {
    /// `scylla://user:password@host1:9042,host2/keyspace?tls=true&replication_factor=3`.
    /// Several hosts are allowed, so this is parsed by hand rather than as a single-authority URL.
    pub fn parse(url: &str) -> Result<Self> {
        let (_, location) = url.split_once("://").ok_or_else(|| invalid("expected scylla://"))?;
        let (location, options) = location.split_once('?').unwrap_or((location, ""));
        let (authority, keyspace) = location.split_once('/').ok_or_else(|| invalid("the path must name a keyspace"))?;

        let (credentials, hosts) = match authority.rsplit_once('@') {
            Some((credentials, hosts)) => (Some(Credentials::parse(credentials)?), hosts),
            None => (None, authority),
        };

        let mut parsed = Self {
            hosts: parse_hosts(hosts)?,
            credentials,
            keyspace: parse_keyspace(keyspace)?,
            uses_tls: false,
            replication_factor: 1,
        };

        for option in options.split('&').filter(|option| !option.is_empty()) {
            parsed.set_option(option)?;
        }

        Ok(parsed)
    }

    fn set_option(&mut self, option: &str) -> Result<()> {
        match option.split_once('=').unwrap_or((option, "")) {
            ("tls" | "ssl", setting) => self.uses_tls = matches!(setting, "true" | "1" | "yes"),
            ("replication_factor", setting) => {
                self.replication_factor =
                    setting.parse().map_err(|_| invalid("replication_factor must be a number"))?;
            }
            (name, _) => return Err(invalid(&format!("unknown option {name:?}"))),
        }

        Ok(())
    }
}

impl Credentials {
    fn parse(credentials: &str) -> Result<Self> {
        let (user, password) = credentials.split_once(':').unwrap_or((credentials, ""));

        Ok(Self { user: percent_decode(user)?, password: percent_decode(password)? })
    }
}

fn invalid(message: &str) -> DbError {
    DbError::connect(format!("invalid Scylla URL: {message}"))
}

fn parse_hosts(hosts: &str) -> Result<Vec<String>> {
    let has_port = |host: &str| host.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());

    let hosts: Vec<String> = hosts
        .split(',')
        .filter(|host| !host.is_empty())
        .map(|host| if has_port(host) { host.to_owned() } else { format!("{host}:9042") })
        .collect();

    if hosts.is_empty() {
        return Err(invalid("no hosts"));
    }

    Ok(hosts)
}

fn parse_keyspace(path: &str) -> Result<String> {
    let keyspace = path.trim_end_matches('/');
    let has_valid_characters = keyspace.chars().all(|character| character.is_ascii_alphanumeric() || character == '_');

    if keyspace.is_empty() || keyspace.len() > 48 || !has_valid_characters {
        return Err(invalid("the keyspace must be 1 to 48 letters, digits and underscores"));
    }

    Ok(keyspace.to_owned())
}

fn percent_decode(text: &str) -> Result<String> {
    let mut segments = text.split('%');
    let mut decoded = segments.next().unwrap_or_default().as_bytes().to_vec();

    for segment in segments {
        let (digits, rest) = segment.split_at_checked(2).ok_or_else(|| invalid("bad percent-encoding"))?;
        let byte = u8::from_str_radix(digits, 16).map_err(|_| invalid("bad percent-encoding"))?;

        decoded.push(byte);
        decoded.extend_from_slice(rest.as_bytes());
    }

    String::from_utf8(decoded).map_err(|_| invalid("the credentials are not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_host_urls() {
        let url =
            ScyllaUrl::parse("scylla://bot:p%40ss@10.0.0.1,10.0.0.2:19042/nyx?tls=true&replication_factor=3").unwrap();
        let credentials = url.credentials.unwrap();
        assert_eq!(url.hosts, vec!["10.0.0.1:9042", "10.0.0.2:19042"]);
        assert_eq!((credentials.user.as_str(), credentials.password.as_str()), ("bot", "p@ss"));
        assert_eq!((url.keyspace.as_str(), url.uses_tls, url.replication_factor), ("nyx", true, 3));
        assert!(ScyllaUrl::parse("scylla://host/bad-name").is_err());
        assert!(ScyllaUrl::parse("scylla://host/ks?nope=1").is_err());
    }
}
