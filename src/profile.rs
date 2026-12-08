//! Managed block of shell integrations in the PowerShell profiles. The block is rebuilt on each run.

use crate::catalog::Package;
use crate::install::Context;
use std::fs;
use std::io;
use std::path::Path;

// Same markers as the PowerShell version of fwin, so its block gets replaced too
const BEGIN: &str = "# >>> fwin shell integrations >>>";
const END: &str = "# <<< fwin shell integrations <<<";

// Some sessions (e.g. over SSH) start without the PATH entries from the registry, which hides installed tools.
// Missing entries are appended rather than replacing PATH, so entries set by the terminal itself are kept.
const PATH_FIX: &str = r#"# Add PATH entries from the registry that this session is missing
foreach ($dir in ([Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')) -split ';')
{
  if ($dir -and ($env:Path -split ';') -notcontains $dir) { $env:Path += ";$dir" }
}"#;

pub fn block(packages: &[&Package]) -> String {
    let mut lines = vec![
        BEGIN.to_string(),
        "# Managed by fwin, changes inside this block get overwritten.".into(),
    ];
    lines.extend(PATH_FIX.lines().map(String::from));
    for pkg in packages {
        let Some(init) = &pkg.shell_init else {
            continue;
        };
        // Guarded so the profile does not break if the tool gets uninstalled later
        lines.push(format!("# {}", pkg.name));
        lines.push(format!(
            "if (Get-Command {} -ErrorAction SilentlyContinue)",
            init.command
        ));
        lines.push("{".into());
        lines.extend(init.powershell.iter().map(|l| format!("  {l}")));
        lines.push("}".into());
    }
    lines.push(END.into());
    lines.join("\r\n")
}

/// Replaces the managed block in `content`, or appends it
fn merge(content: &str, block: &str) -> String {
    if let Some(start) = content.find(BEGIN)
        && let Some(len) = content[start..].find(END)
    {
        let end = start + len + END.len();
        return format!("{}{block}{}", &content[..start], &content[end..]);
    }
    let content = content.trim_end();
    let sep = if content.is_empty() { "" } else { "\r\n\r\n" };
    format!("{content}{sep}{block}\r\n")
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Encoding {
    Utf8Bom,
    Utf8,
    Utf16Le,
}

fn decode(bytes: &[u8]) -> Option<(String, Encoding)> {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return Some((String::from_utf8(rest.to_vec()).ok()?, Encoding::Utf8Bom));
    }
    // Windows PowerShell 5.1 writes UTF-16 with `>` and Out-File
    if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|c| Some(u16::from_le_bytes([c[0], *c.get(1)?])))
            .collect::<Option<_>>()?;
        return Some((String::from_utf16(&units).ok()?, Encoding::Utf16Le));
    }
    Some((String::from_utf8(bytes.to_vec()).ok()?, Encoding::Utf8))
}

fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => [b"\xEF\xBB\xBF", text.as_bytes()].concat(),
        Encoding::Utf16Le => [0xFEFFu16]
            .into_iter()
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect(),
    }
}

/// Writes the block into the Windows PowerShell 5.1 and PowerShell 7+ profiles, which are separate files
pub fn update(documents: &Path, block: &str) -> Result<(), String> {
    for dir in ["WindowsPowerShell", "PowerShell"] {
        let path = documents.join(dir).join("profile.ps1");
        let (content, encoding) = match fs::read(&path) {
            // Without a BOM, Windows PowerShell 5.1 reads the file in the ANSI code page
            Err(e) if e.kind() == io::ErrorKind::NotFound => (String::new(), Encoding::Utf8Bom),
            Err(e) => return Err(format!("{}: {e}", path.display())),
            Ok(bytes) => match decode(&bytes) {
                Some(decoded) => decoded,
                None => {
                    eprintln!(
                        "warning: {} is neither UTF-8 nor UTF-16, leaving it alone",
                        path.display()
                    );
                    continue;
                }
            },
        };

        let updated = merge(&content, block);
        if updated == content {
            println!("{} is up to date", path.display());
            continue;
        }
        fs::create_dir_all(documents.join(dir)).ctx(documents.join(dir).display())?;
        // Write then rename, so a crash never leaves a truncated profile
        let tmp = path.with_extension("ps1.fwin-tmp");
        fs::write(&tmp, encode(&updated, encoding))
            .and_then(|()| fs::rename(&tmp, &path))
            .ctx(path.display())?;
        println!("Updated shell integrations in {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_then_replaces_the_block_in_place() {
        let user = "Set-Alias g git\r\n";
        let first = merge(user, &format!("{BEGIN}\r\nold\r\n{END}"));
        assert_eq!(
            first,
            format!("Set-Alias g git\r\n\r\n{BEGIN}\r\nold\r\n{END}\r\n")
        );

        let with_after = format!("{first}# mine after\r\n");
        let second = merge(&with_after, &format!("{BEGIN}\r\nnew\r\n{END}"));
        assert_eq!(
            second,
            format!("Set-Alias g git\r\n\r\n{BEGIN}\r\nnew\r\n{END}\r\n# mine after\r\n")
        );
        assert_eq!(merge("", "B"), "B\r\n");
    }

    #[test]
    fn block_guards_each_snippet() {
        let catalog = crate::catalog::load();
        let zoxide = catalog.iter().find(|p| p.app() == "zoxide").unwrap();
        let block = block(&[zoxide]);
        assert!(block.starts_with(BEGIN) && block.ends_with(END));
        assert!(block.contains("# zoxide\r\nif (Get-Command zoxide -ErrorAction SilentlyContinue)\r\n{\r\n  Invoke-Expression"));
    }

    #[test]
    fn encodings_round_trip() {
        for encoding in [Encoding::Utf8, Encoding::Utf8Bom, Encoding::Utf16Le] {
            let text = "Write-Host 'héllo ✨'\r\n";
            assert_eq!(
                decode(&encode(text, encoding)),
                Some((text.to_string(), encoding))
            );
        }
        assert_eq!(decode(b"caf\xE9"), None); // ANSI, not UTF-8
    }
}
