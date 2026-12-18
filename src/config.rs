use std::env;

use jiff::tz::TimeZone;

// Neither the token nor the enclosing configuration should implement Debug.
pub struct Token(String);

impl Token {
    fn parse(value: String) -> Result<Self, &'static str> {
        const INVALID: &str = "Некорректный формат TELEGRAM_BOT_TOKEN.";
        let (id, secret) = value.split_once(':').ok_or(INVALID)?;
        if telegram_id(id).is_none()
            || !(20..=128).contains(&secret.len())
            || !secret
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(INVALID);
        }
        Ok(Self(value))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

pub struct Config {
    pub token: Token,
    pub zone: TimeZone,
}

impl Config {
    pub fn from_env() -> Result<Self, &'static str> {
        let token = env::var("TELEGRAM_BOT_TOKEN").map_err(|_| "Задайте TELEGRAM_BOT_TOKEN.")?;
        let zone = env::var("FAMILY_TZ").map_err(|_| "Задайте FAMILY_TZ.")?;
        Ok(Self {
            token: Token::parse(token)?,
            zone: TimeZone::get(&zone).map_err(|_| "Проверьте FAMILY_TZ и установку tzdata.")?,
        })
    }
}

fn telegram_id(value: &str) -> Option<i64> {
    if !value.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value
        .parse()
        .ok()
        .filter(|id| (1..(1_i64 << 52)).contains(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_cannot_change_url_or_leak_in_error() {
        let secret = "x".repeat(35);
        assert!(Token::parse(format!("1:{secret}")).is_ok());
        for suffix in ["/other", "?query", " ", "\n", "#", "@", ":"] {
            let error = Token::parse(format!("1:{secret}{suffix}")).err().unwrap();
            assert!(!error.contains(&secret));
        }
        assert!(Token::parse(String::new()).is_err());
    }
}
