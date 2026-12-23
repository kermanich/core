//! Whether this computer believes the certificates of the VM. Only after a yes, and it can be taken back.
use super::{door, fault, sure};
use crate::{Out, files::at};
use kermanich_proto::Fault;
use std::{fs, path::Path, process::Command};

const ASKS: &str = "This computer will accept every certificate that the VM signs, for any name. Whoever is root in the VM \
could then show this computer a false one. It is for you alone, and `kermanich dev trust --remove` takes it back.";

pub async fn run(f: &Path, remove: bool, yes: bool) -> Out {
    if remove {
        return Ok((forget(f)?, 0));
    }
    let text = door::text(&f.join("run"), "authority").await?;
    if !text.contains("BEGIN CERTIFICATE") {
        return Err(fault("the VM has no certificates yet").fix("apply a Route first"));
    }
    let file = f.join("authority.pem");
    fs::write(&file, text).map_err(at(&file))?;
    if !cfg!(target_os = "macos") {
        // It needs root, and we do not ask for that. Whoever types it has decided.
        mark(f)?;
        return Ok((format!("{ASKS}\n\nIf you want that:\n\n{}", linux(&file)), 0));
    }
    sure(yes, ASKS)?;
    let chain = keychain()?;
    let mut c = Command::new("/usr/bin/security");
    c.args(["add-trusted-cert", "-r", "trustRoot", "-p", "ssl", "-k"]).arg(&chain).arg(&file);
    if !c.status().is_ok_and(|s| s.success()) {
        return Err(fault("the system did not take it. Nothing was changed"));
    }
    mark(f)?;
    Ok(("Safari and Chrome accept it now. Firefox has a list of its own, and asks once.\n".into(), 0))
}
fn mark(f: &Path) -> Result<(), Fault> {
    fs::write(f.join("trusted"), "").map_err(at(f))
}
fn keychain() -> Result<std::path::PathBuf, Fault> {
    let home = std::env::var_os("HOME").ok_or_else(|| fault("HOME is not set"))?;
    Ok(Path::new(&home).join("Library/Keychains/login.keychain-db"))
}
fn linux(file: &Path) -> String {
    let f = file.display();
    format!(
        "  Debian, Ubuntu:  sudo cp {f} /usr/local/share/ca-certificates/kermanich-dev.crt && sudo update-ca-certificates\n  \
         Fedora, Arch:    sudo trust anchor {f}\n  \
         Chrome:          certutil -d sql:$HOME/.pki/nssdb -A -t C,, -n kermanich-dev -i {f}\n  \
         Firefox:         Settings, Certificates, Authorities, Import\n"
    )
}
/// Takes the trust back, or says how. Does nothing if there never was any.
pub fn forget(f: &Path) -> Result<String, Fault> {
    let (file, mark) = (f.join("authority.pem"), f.join("trusted"));
    if !mark.exists() {
        return Ok("This computer does not trust the VM.\n".into());
    }
    if !cfg!(target_os = "macos") {
        fs::remove_file(&mark).map_err(at(&mark))?;
        let f = file.display();
        return Ok(format!(
            "If you ran the commands of `kermanich dev trust`, take them back:\n\n  \
             Debian, Ubuntu:  sudo rm /usr/local/share/ca-certificates/kermanich-dev.crt && sudo update-ca-certificates --fresh\n  \
             Fedora, Arch:    sudo trust anchor --remove {f}\n  \
             Chrome:          certutil -d sql:$HOME/.pki/nssdb -D -n kermanich-dev\n  \
             Firefox:         Settings, Certificates, Authorities, Delete\n"
        ));
    }
    let ok = Command::new("/usr/bin/security").arg("remove-trusted-cert").arg(&file).status();
    if !ok.is_ok_and(|s| s.success()) {
        // Without the file nobody could take it back any more.
        return Err(fault("the system did not take the trust back").fix(format!(
            "in the app Keychain Access delete `kermanich local CA`, and then: rm {}",
            mark.display()
        )));
    }
    fs::remove_file(&mark).map_err(at(&mark))?;
    Ok("This computer does not trust the VM any more.\n".into())
}
