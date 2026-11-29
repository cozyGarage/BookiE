use crate::i18n::tr;
use bookie_app_services::dial_identity::DialSetting;

pub fn reconnect_notice(changes: &[DialSetting]) -> Option<String> {
    if changes.is_empty() {
        return None;
    }
    let names = changes
        .iter()
        .copied()
        .map(setting_label)
        .collect::<Vec<_>>()
        .join(", ");
    Some(tr!(
        "Saved. The open session still uses the previous {settings}. Disconnect and connect again to apply the change."
    )
    .replace("{settings}", &names))
}

fn setting_label(setting: DialSetting) -> String {
    match setting {
        DialSetting::Host => tr!("host"),
        DialSetting::Port => tr!("port"),
        DialSetting::Database => tr!("database"),
        DialSetting::Username => tr!("user name"),
        DialSetting::Password => tr!("password"),
        DialSetting::Socket => tr!("socket"),
        DialSetting::Encryption => tr!("encryption"),
        DialSetting::Authentication => tr!("authentication method"),
        DialSetting::SshTunnel => tr!("SSH tunnel"),
        DialSetting::ReadOnly => tr!("read-only mode"),
        DialSetting::Environment => tr!("environment"),
        DialSetting::QueryTimeout => tr!("query timeout"),
        DialSetting::ConnectTimeout => tr!("connect timeout"),
        DialSetting::AuthSource => tr!("authentication source"),
        DialSetting::AttachedDatabases => tr!("attached databases"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_lists_every_changed_setting() {
        assert_eq!(reconnect_notice(&[]), None);
        let text = reconnect_notice(&[DialSetting::Host, DialSetting::Password]).unwrap();
        assert!(text.contains("host, password"));
    }
}
