use std::sync::OnceLock;

use oo7::Keyring;
use pgwatch_core::PgConnectionConfig;
use tokio::runtime::Runtime;

static SECRET_RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();

fn runtime() -> Result<&'static Runtime, String> {
    match SECRET_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("pgwatch-secrets")
            .build()
            .map_err(|err| format!("Unable to initialize secure password storage: {err}"))
    }) {
        Ok(runtime) => Ok(runtime),
        Err(err) => Err(err.clone()),
    }
}

fn attributes(config: &PgConnectionConfig) -> Vec<(String, String)> {
    vec![
        ("application".into(), "me.yashgaurkar.PgWatch".into()),
        ("host".into(), config.host.clone()),
        ("port".into(), config.port.to_string()),
        ("database".into(), config.dbname.clone()),
        ("username".into(), config.user.clone()),
    ]
}

fn item_label(config: &PgConnectionConfig) -> String {
    format!(
        "PgWatch: {}@{}:{}/{}",
        config.user, config.host, config.port, config.dbname
    )
}

pub fn store_password(config: &PgConnectionConfig, password: &str) -> Result<(), String> {
    let attributes = attributes(config);
    let label = item_label(config);
    runtime()?.block_on(async move {
        let keyring = Keyring::new()
            .await
            .map_err(|_| "Unable to access secure password storage.".to_string())?;
        keyring
            .create_item(&label, &attributes, oo7::Secret::text(password), true)
            .await
            .map_err(|_| "Unable to save the password to secure storage.".to_string())
    })
}

pub fn load_password(config: &PgConnectionConfig) -> Result<Option<String>, String> {
    let attributes = attributes(config);
    runtime()?.block_on(async move {
        let keyring = Keyring::new()
            .await
            .map_err(|_| "Unable to access secure password storage.".to_string())?;
        let items = keyring
            .search_items(&attributes)
            .await
            .map_err(|_| "Unable to read the password from secure storage.".to_string())?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        let secret = item
            .secret()
            .await
            .map_err(|_| "Unable to read the password from secure storage.".to_string())?;
        let password = secret
            .as_str()
            .ok_or_else(|| "The saved password is not valid UTF-8.".to_string())?;
        Ok(Some(password.to_owned()))
    })
}

pub fn delete_password(config: &PgConnectionConfig) -> Result<(), String> {
    let attributes = attributes(config);
    runtime()?.block_on(async move {
        let keyring = Keyring::new()
            .await
            .map_err(|_| "Unable to access secure password storage.".to_string())?;
        keyring
            .delete(&attributes)
            .await
            .map_err(|_| "Unable to remove the password from secure storage.".to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_attributes_are_scoped_to_the_database_identity() {
        let config = PgConnectionConfig::new("Development", "localhost", 5432, "app", "reader");
        let attributes = attributes(&config);

        assert!(attributes.contains(&("application".into(), "me.yashgaurkar.PgWatch".into())));
        assert!(attributes.contains(&("host".into(), "localhost".into())));
        assert!(attributes.contains(&("port".into(), "5432".into())));
        assert!(attributes.contains(&("database".into(), "app".into())));
        assert!(attributes.contains(&("username".into(), "reader".into())));
        assert!(!item_label(&config).contains("password"));
    }
}
