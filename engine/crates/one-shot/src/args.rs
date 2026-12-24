//! The command line: every flag once, with its value. A value that is not one of the allowed ones is a usage error.

use hypertrial_contracts::Cost;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The flags, in the order the README gives them.
const FLAGS: [&str; 7] = [
    "--workspace",
    "--prompt-file",
    "--provider",
    "--model",
    "--max-dollars",
    "--transfer-log",
    "--credentials",
];

/// The settings of a run, after the command line is checked.
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub workspace: PathBuf,
    pub prompt_file: PathBuf,
    pub model: String,
    pub max_cost: Cost,
    pub transfer_log: PathBuf,
}

/// Checks the command line. A usage error is returned as its message, which never echoes an unknown argument: an argument
/// might be a key given by mistake.
pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut values: BTreeMap<&str, &str> = BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        let name = args[index].as_str();
        if !FLAGS.contains(&name) {
            return Err("an argument is not one of the flags of hypertrial-one-shot".to_owned());
        }
        let value = args
            .get(index + 1)
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| format!("{name} needs a value"))?;
        if values.insert(name, value.as_str()).is_some() {
            return Err(format!("{name} is given more than once"));
        }
        index += 2;
    }
    let get = |name: &str| {
        values
            .get(name)
            .copied()
            .ok_or_else(|| format!("{name} is required"))
    };
    let workspace = PathBuf::from(get("--workspace")?);
    let prompt_file = PathBuf::from(get("--prompt-file")?);
    if get("--provider")? != "openai" {
        return Err("--provider must be openai".to_owned());
    }
    let model = get("--model")?.to_owned();
    let max_cost = dollars_to_micro(get("--max-dollars")?)
        .map(Cost::from_micro_dollars)
        .ok_or_else(|| {
            "--max-dollars must be a decimal with at most six digits after the point".to_owned()
        })?;
    let transfer_log = PathBuf::from(get("--transfer-log")?);
    if get("--credentials")? != "keychain" {
        return Err("--credentials must be keychain".to_owned());
    }
    Ok(Options {
        workspace,
        prompt_file,
        model,
        max_cost,
        transfer_log,
    })
}

/// A decimal dollar amount as micro-dollars, exactly. More than six digits after the point is refused rather than rounded.
pub fn dollars_to_micro(text: &str) -> Option<u64> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) if digits(fraction) && fraction.len() <= 6 => {
            (whole, format!("{fraction:0<6}"))
        }
        Some(_) => return None,
        None => (text, "0".repeat(6)),
    };
    if !digits(whole) {
        return None;
    }
    let fraction: u64 = fraction.parse().ok()?;
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(1_000_000)?
        .checked_add(fraction)
}

#[cfg(test)]
mod tests {
    use super::dollars_to_micro;

    #[test]
    fn a_decimal_amount_is_micro_dollars_exactly() {
        assert_eq!(dollars_to_micro("0.05"), Some(50_000));
        assert_eq!(dollars_to_micro("1"), Some(1_000_000));
        assert_eq!(dollars_to_micro("0.000001"), Some(1));
        assert_eq!(dollars_to_micro("0.0000001"), None);
        assert_eq!(dollars_to_micro("-1"), None);
        assert_eq!(dollars_to_micro("1e3"), None);
        assert_eq!(dollars_to_micro(""), None);
        assert_eq!(dollars_to_micro("."), None);
    }
}
