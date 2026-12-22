use crate::deploy::extras::{validate_recovery_key_path, validate_recovery_password};
use crate::sys;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl CarryCommand {
    pub fn new(program: &str, args: Vec<String>) -> CarryCommand {
        return CarryCommand {
            program: program.to_owned(),
            args,
        };
    }

    pub fn arg_refs(&self) -> Vec<&str> {
        return self.args.iter().map(String::as_str).collect();
    }

    pub fn render(&self) -> String {
        return sys::render_command(&self.program, &self.args);
    }

    pub fn render_batch(&self) -> String {
        let args = self.args.iter().map(|arg| {
            if arg.contains(|ch: char| ch.is_whitespace() || "&|<>^()".contains(ch)) {
                return format!("\"{arg}\"");
            }
            return arg.clone();
        });
        return std::iter::once(self.program.clone())
            .chain(args)
            .collect::<Vec<String>>()
            .join(" ");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BitLockerKey {
    RecoveryPassword(String),
    RecoveryKeyFile(String),
}

pub fn bitlocker_unlock_command(drive: &str, key: &BitLockerKey) -> Result<CarryCommand, String> {
    let volume = normalize_drive(drive)?;
    return match key {
        BitLockerKey::RecoveryPassword(password) => {
            let password = validate_recovery_password(password)?;
            Ok(CarryCommand::new(
                "manage-bde",
                vec![
                    String::from("-unlock"),
                    volume,
                    String::from("-recoverypassword"),
                    password,
                ],
            ))
        }
        BitLockerKey::RecoveryKeyFile(path) => {
            let path = validate_recovery_key_path(path)?;
            Ok(CarryCommand::new(
                "manage-bde",
                vec![
                    String::from("-unlock"),
                    volume,
                    String::from("-recoverykey"),
                    path,
                ],
            ))
        }
    };
}

pub fn bitlocker_suspend_command(drive: &str) -> CarryCommand {
    return CarryCommand::new(
        "manage-bde",
        ["-protectors", "-disable", drive.trim_end_matches('\\')]
            .map(String::from)
            .to_vec(),
    );
}

pub fn bitlocker_resume_command(drive: &str) -> CarryCommand {
    return CarryCommand::new(
        "manage-bde",
        ["-protectors", "-enable", drive.trim_end_matches('\\')]
            .map(String::from)
            .to_vec(),
    );
}

pub fn bitlocker_protected_command(drive: &str) -> CarryCommand {
    return CarryCommand::new(
        "manage-bde",
        [
            "-status",
            drive.trim_end_matches('\\'),
            "-protectionaserrorlevel",
        ]
        .map(String::from)
        .to_vec(),
    );
}

pub fn bitlocker_delete_protectors_command(drive: &str) -> CarryCommand {
    return CarryCommand::new(
        "manage-bde",
        ["-protectors", "-delete", drive.trim_end_matches('\\')]
            .map(String::from)
            .to_vec(),
    );
}

pub fn bitlocker_off_command(drive: &str) -> CarryCommand {
    return CarryCommand::new(
        "manage-bde",
        ["-off", drive.trim_end_matches('\\')]
            .map(String::from)
            .to_vec(),
    );
}

pub fn require_source_unlocked(
    locked: bool,
    unlock: Option<&BitLockerKey>,
    drive: &str,
) -> Result<Option<CarryCommand>, String> {
    if !locked {
        return Ok(None);
    }
    let Some(key) = unlock else {
        return Err(format!(
            "Drive {drive} is locked by BitLocker. Provide a recovery password or a .bek recovery key file before keeping your old files."
        ));
    };
    return Ok(Some(bitlocker_unlock_command(drive, key)?));
}

fn normalize_drive(drive: &str) -> Result<String, String> {
    let trimmed = drive.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphabetic() {
        return Ok(format!("{}:", trimmed.to_ascii_uppercase()));
    }
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Ok(format!("{}:", trimmed[..1].to_ascii_uppercase()));
    }
    return Err(format!("Invalid drive letter: '{drive}'."));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitlocker_unlock_commands_and_precondition() {
        let command = bitlocker_unlock_command(
            "c:",
            &BitLockerKey::RecoveryPassword(String::from(
                "668976-510873-597465-719598-358666-463518-550462-075460",
            )),
        )
        .unwrap();
        assert_eq!(
            command.render(),
            "manage-bde -unlock C: -recoverypassword 668976-510873-597465-719598-358666-463518-550462-075460"
        );
        let command = bitlocker_unlock_command(
            r"E:",
            &BitLockerKey::RecoveryKeyFile(String::from(r"F:\keys\recovery.bek")),
        )
        .unwrap();
        assert_eq!(
            command.render(),
            r"manage-bde -unlock E: -recoverykey F:\keys\recovery.bek"
        );
        assert!(
            bitlocker_unlock_command("bad", &BitLockerKey::RecoveryPassword(String::from("x")))
                .is_err()
        );
        assert!(
            bitlocker_unlock_command("C:", &BitLockerKey::RecoveryPassword(String::new())).is_err()
        );
        assert!(
            bitlocker_unlock_command("E:", &BitLockerKey::RecoveryPassword(String::from("abc")))
                .is_err()
        );
        assert!(
            bitlocker_unlock_command(
                "E:",
                &BitLockerKey::RecoveryKeyFile(String::from("F:\\bad\npath"))
            )
            .is_err()
        );
        assert!(
            require_source_unlocked(false, None, "C:")
                .unwrap()
                .is_none()
        );
        let err = require_source_unlocked(true, None, "C:").unwrap_err();
        assert!(err.contains("BitLocker"), "{err}");
        let password = String::from("668976-510873-597465-719598-358666-463518-550462-075460");
        assert!(
            require_source_unlocked(
                true,
                Some(&BitLockerKey::RecoveryPassword(String::from("abc"))),
                "C:"
            )
            .is_err()
        );
        assert!(
            require_source_unlocked(
                true,
                Some(&BitLockerKey::RecoveryPassword(String::from(
                    "111111-222222-333333-444444-555555-666666-777777-888888"
                ))),
                "C:"
            )
            .is_err()
        );
        let unlock = require_source_unlocked(
            true,
            Some(&BitLockerKey::RecoveryPassword(password.clone())),
            "C:",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            unlock.render(),
            format!("manage-bde -unlock C: -recoverypassword {password}")
        );
        return;
    }
}
