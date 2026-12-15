// Keep the wrapping key out of the portable JSON file and database backups.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("OS randomness unavailable"))?;
    Ok(bytes)
}

fn wrapping_key(path: &Path, create: bool) -> Result<LessSafeKey> {
    if create && !path.try_exists()? {
        let mut temp = NamedTempFile::new_in(path.parent().context("missing data directory")?)?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        temp.write_all(&random::<32>()?)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(path)?;
    }
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let mut file = fs::File::options()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.nlink() == 1
            && meta.mode() & 0o077 == 0
            && meta.len() == 32,
        "expected a private model key file owned by this user"
    );
    let mut bytes = [0; 32];
    file.read_exact(&mut bytes)?;
    let key = UnboundKey::new(&AES_256_GCM, &bytes)
        .map_err(|_| anyhow::anyhow!("invalid wrapping key"))?;
    Ok(LessSafeKey::new(key))
}

pub(super) fn seal(path: &Path, endpoint: &str, key: &str) -> Result<String> {
    if key.is_empty() {
        return Ok(String::new());
    }
    let nonce = random::<NONCE_LEN>()?;
    let mut body = key.as_bytes().to_vec();
    wrapping_key(path, true)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(endpoint.trim()),
            &mut body,
        )
        .map_err(|_| anyhow::anyhow!("cannot encrypt model key"))?;
    Ok(format!(
        "v1:{}",
        STANDARD.encode([nonce.as_slice(), &body].concat())
    ))
}

pub(super) fn open(path: &Path, endpoint: &str, encrypted: &str) -> Result<String> {
    if encrypted.is_empty() {
        return Ok(String::new());
    }
    let mut bytes = STANDARD.decode(
        encrypted
            .strip_prefix("v1:")
            .context("unknown model key format")?,
    )?;
    ensure!(bytes.len() >= NONCE_LEN, "invalid model key");
    let (nonce, body) = bytes.split_at_mut(NONCE_LEN);
    let key = wrapping_key(path, false)?
        .open_in_place(
            Nonce::assume_unique_for_key(nonce.try_into()?),
            Aad::from(endpoint.trim()),
            body,
        )
        .map_err(|_| anyhow::anyhow!("model key or endpoint changed"))?;
    Ok(std::str::from_utf8(key)?.into())
}
