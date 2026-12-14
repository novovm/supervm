//! A host-local qualification signer for the pinned arithmetic program.
//! Its signature context is deliberately separate from asset admission.

#[path = "../../../../crates/novovm-protocol/src/private_nov/independent/rep4.rs"]
mod rep4;

use fips204::ml_dsa_65;
#[cfg(not(feature = "unsigned-review"))]
use fips204::traits::{KeyGen, Signer};
use fips204::traits::{SerDes, Verifier};
use sha2::{Digest, Sha256, Sha512};
#[cfg(not(feature = "unsigned-review"))]
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Digest64 = [u8; 64];
type PublicKey = [u8; ml_dsa_65::PK_LEN];
// Reject feature unification selecting a different protocol in the dependency.
const SIX: bool = cfg!(feature = "k13-uca32-six-research");
const _: () = assert!(
    novovm_protocol::private_nov_k13::UCA32
        && SIX == novovm_protocol::private_nov_k13::SIX_RESEARCH
);
const PARTIES: usize = 4;
const CHAIN_BYTES: usize = 8 + 32 + 4 + 8;
const PARENT_END: usize = CHAIN_BYTES + 64;
const SESSION_END: usize = PARENT_END + 32;
const EFFECT_END: usize = SESSION_END + 64;
const NULLIFIER_END: usize = EFFECT_END + 32;
const STATEMENT_SIZE: usize = NULLIFIER_END + 3 * 32;
const QUERY_WORDS: usize = 8;
const AMOUNT_WORDS: usize = 4;
const STATE_ROWS: usize = 8;
const STATE_WORDS: usize = 2 * STATE_ROWS * (1 + QUERY_WORDS + AMOUNT_WORDS);
const PAYMENT_WORDS: usize = QUERY_WORDS + 5 * AMOUNT_WORDS;
const APPROVAL_WORDS: usize = QUERY_WORDS + AMOUNT_WORDS + 4 * QUERY_WORDS + 64 / 4;
const MANIFEST: &str = include_str!("../../mpc/hidden_query_joint.sha256");
const CONTEXT: &[u8] = b"NOVOVM/research/rep4-arithmetic-qualification/v2";

struct Statement {
    pinned: Option<([u8; rep4::PIN_BYTES], [u8; 32], [u8; REVIEW_BYTES])>,
    digest: Digest64,
    effect: Digest64,
    nullifier: [u8; 32],
    commitments: [u8; 96],
    #[cfg(not(feature = "unsigned-review"))]
    roster: [PublicKey; PARTIES],
    transport: [[u8; 32]; PARTIES],
    peer_hash: [u8; 32],
}

fn decode_id(value: &str) -> Result<[u8; 32]> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("session identifier must be 64 lowercase hexadecimal digits".into());
    }
    let mut decoded = [0; 32];
    for (index, byte) in decoded.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[2 * index..2 * index + 2], 16)?;
    }
    Ok(decoded)
}

fn private_dir(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir()
        || meta.permissions().mode() & 0o7777 != 0o700
        || meta.uid() != fs::metadata("/proc/self")?.uid()
    {
        return Err("expected a node-owned 0700 directory".into());
    }
    Ok(())
}

fn private_file(path: &Path, limit: u64) -> Result<File> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file()
        || meta.permissions().mode() & 0o7777 != 0o600
        || meta.uid() != fs::metadata("/proc/self")?.uid()
        || meta.nlink() != 1
        || meta.len() > limit
    {
        return Err("expected a bounded 0600 regular file in the private node directory".into());
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if opened.dev() != meta.dev()
        || opened.ino() != meta.ino()
        || opened.ctime() != meta.ctime()
        || opened.ctime_nsec() != meta.ctime_nsec()
    {
        return Err("private file changed during open".into());
    }
    Ok(file)
}

fn read_private(path: &Path, limit: u64) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(limit as usize + 1));
    private_file(path, limit)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if (bytes.len() as u64) > limit {
        return Err("node input exceeds its size limit".into());
    }
    Ok(bytes)
}

fn exact<const N: usize>(path: &Path) -> Result<[u8; N]> {
    Ok(read_private(path, N as u64)?.as_slice().try_into()?)
}

// Re-open the native rep4::bind digest. A mutable local pin or a
// substituted mirror must not select shares outside the common statement.
const REVIEW_BYTES: usize = 32 + 96 + 2 * PARTIES * 32;
fn check_review(
    party: usize,
    pin: &[u8; rep4::PIN_BYTES],
    neighbor: &[u8; 32],
    review: &[u8; REVIEW_BYTES],
) -> Result<()> {
    if party >= PARTIES || pin[40..44] != rep4::PROFILE {
        return Err("unexpected UCA32 party or profile".into());
    }
    let effect = Sha512::new()
        .chain_update(b"NOV/uca32/rep4/effect/v1\0")
        .chain_update(&pin[..SESSION_END])
        .chain_update(review)
        .finalize();
    let hash_at = |idx: usize| &review[128 + 32 * idx..128 + 32 * (idx + 1)];
    if effect[..] != pin[SESSION_END..EFFECT_END]
        || hash_at(party) != &pin[STATEMENT_SIZE..STATEMENT_SIZE + 32]
        || hash_at(PARTIES + party) != &pin[STATEMENT_SIZE + 32..]
        || hash_at(PARTIES + (party + 1) % PARTIES) != neighbor
    {
        return Err("UCA32 input hashes disagree with the reviewed effect".into());
    }
    Ok(())
}

fn read_statement(node: &Path, session: &Path, id: [u8; 32], party: usize) -> Result<Statement> {
    let bytes = exact::<STATEMENT_SIZE>(&session.join("statement.bin"))?;
    let configuration = exact::<CHAIN_BYTES>(&node.join("chain.bin"))?;
    let parent = exact::<64>(&node.join("parent.bin"))?;
    if bytes[..CHAIN_BYTES] != configuration
        || bytes[CHAIN_BYTES..PARENT_END] != parent
        || bytes[PARENT_END..SESSION_END] != id
    {
        return Err("statement does not match this node's chain, epoch, parent, or session".into());
    }

    let bytes_roster = exact::<{ PARTIES * ml_dsa_65::PK_LEN }>(&node.join("roster.bin"))?;
    let roster: [PublicKey; PARTIES] = std::array::from_fn(|index| {
        let offset = index * ml_dsa_65::PK_LEN;
        bytes_roster[offset..offset + ml_dsa_65::PK_LEN]
            .try_into()
            .unwrap()
    });
    for (index, key) in roster.iter().enumerate() {
        if roster[..index].contains(key) {
            return Err("committee roster repeats a public key".into());
        }
        ml_dsa_65::PublicKey::try_from_bytes(*key)
            .map_err(|_| "invalid committee verification key")?;
    }
    let peers = read_private(&node.join("peers.txt"), 1024)?;
    #[cfg(all(feature = "unsigned-review", not(feature = "lab-review")))]
    local_only(&peers)?;
    let mut program = Sha256::new();
    for line in MANIFEST.lines() {
        program.update(line.as_bytes());
        program.update(b"\n");
    }
    let mut hash = Sha512::new();
    hash.update(CONTEXT);
    // The transaction envelope tag is shared. Pin the exact suite in
    // the arithmetic transcript as well as in one-time verification.
    if configuration[40..44] == rep4::PROFILE {
        hash.update(novovm_protocol::private_nov_k13::FRAME);
        hash.update(novovm_protocol::private_nov_k13::SPEND_CONTEXT);
    }
    hash.update(program.finalize());
    hash.update(bytes);
    hash.update(bytes_roster);
    let peer_hash: [u8; 32] = Sha256::digest(&*peers).into();
    hash.update(peer_hash);
    let mut transport = [[0u8; 32]; PARTIES];
    for (index, pin) in transport.iter_mut().enumerate() {
        let pem = read_private(&node.join(format!("Player-Data/P{index}.pem")), 8192)?;
        *pin = Sha256::digest(&*pem).into();
        hash.update(*pin);
    }
    // U32Q pins come from independent review, never the session inbox.
    let pinned = if configuration[40..44] == rep4::PROFILE {
        let dir = node.join("reviewed");
        private_dir(&dir)?;
        let pin =
            exact::<{ rep4::PIN_BYTES }>(&dir.join(session.file_name().ok_or("invalid session")?))?;
        if pin[..STATEMENT_SIZE] != bytes {
            return Err("UCA32 review disagrees with proposed packet".into());
        }
        let neighbor = exact::<32>(
            &dir.join(session.file_name().ok_or("invalid session")?)
                .with_extension("mirror"),
        )?;
        let review = exact::<REVIEW_BYTES>(
            &dir.join(session.file_name().ok_or("invalid session")?)
                .with_extension("binding"),
        )?;
        check_review(party, &pin, &neighbor, &review)?;
        Some((pin, neighbor, review))
    } else if !SIX && configuration[40..44] == 1u32.to_be_bytes() {
        None
    } else {
        return Err("unknown arithmetic qualification profile".into());
    };
    Ok(Statement {
        pinned,
        digest: hash.finalize().into(),
        effect: bytes[SESSION_END..EFFECT_END].try_into()?,
        nullifier: bytes[EFFECT_END..NULLIFIER_END].try_into()?,
        commitments: bytes[NULLIFIER_END..].try_into()?,
        #[cfg(not(feature = "unsigned-review"))]
        roster,
        transport,
        peer_hash,
    })
}

#[cfg(not(feature = "unsigned-review"))]
fn release_verified(session: &Path, statement: &Statement) -> Result<()> {
    let receipts = session.join("receipts");
    private_dir(&receipts)?;
    for (index, key) in statement.roster.iter().enumerate() {
        let signature = exact::<{ ml_dsa_65::SIG_LEN }>(&receipts.join(format!("P{index}.sig")))?;
        let key = ml_dsa_65::PublicKey::try_from_bytes(*key)
            .map_err(|_| "invalid committee verification key")?;
        if !key.verify(&statement.digest, &signature, CONTEXT) {
            return Err("participant signature does not authenticate this statement".into());
        }
    }
    // A set of arithmetic qualification signatures has no asset admission authority.
    println!("verified_arithmetic_only_participants={PARTIES}");
    Ok(())
}

fn verify_package(node: &Path) -> Result<()> {
    for line in MANIFEST.lines() {
        let (expected, name) = line.split_once(' ').ok_or("invalid artifact manifest")?;
        let mut artifact = File::open(node.join(name))?;
        let mut hash = Sha256::new();
        std::io::copy(&mut artifact, &mut hash)?;
        if format!("{:x}", hash.finalize()) != expected {
            return Err("pinned Rep4 artifact digest mismatch".into());
        }
    }
    Ok(())
}

struct RuntimeInput(PathBuf);

impl Drop for RuntimeInput {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn stage_input(
    session: &Path,
    party: usize,
    statement: &Statement,
    state: &[u8],
    proposal: &[u8],
    approval: &[u8],
) -> Result<RuntimeInput> {
    let words = |input: &[u8], count: usize| -> Result<Zeroizing<Vec<i64>>> {
        let values = Zeroizing::new(
            std::str::from_utf8(input)?
                .split_ascii_whitespace()
                .map(str::parse::<i64>)
                .collect::<std::result::Result<Vec<_>, _>>()?,
        );
        if values.len() != count {
            return Err("unexpected private share count".into());
        }
        Ok(values)
    };
    let state = words(state, STATE_WORDS)?;
    let proposal = words(proposal, 2 * PAYMENT_WORDS)?;
    let approval = words(approval, 2 * APPROVAL_WORDS)?;
    if let Some((pin, neighbor, _)) = &statement.pinned {
        let frame: &[u8; rep4::SIZE] = pin[..rep4::SIZE].try_into()?;
        let (primary, mirror) = proposal.split_at(PAYMENT_WORDS);
        if !rep4::matches(pin, frame, party, &state, primary)
            || rep4::share_hash((party + 1) % PARTIES, false, mirror) != *neighbor
        {
            return Err("local shares do not match independent UCA32 review".into());
        }
    }
    let path = session.join(format!("runtime-P{party}-0"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let scratch = RuntimeInput(path);
    for word in statement
        .digest
        .chunks_exact(4)
        .chain(statement.nullifier.chunks_exact(4))
        .chain(statement.commitments.chunks_exact(4))
        .chain(statement.effect.chunks_exact(4))
    {
        write!(file, "{} ", u32::from_be_bytes(word.try_into().unwrap()))?;
    }
    for word in state.iter().chain(proposal.iter()).chain(approval.iter()) {
        write!(file, "{word} ")?;
    }
    writeln!(file)?;
    Ok(scratch)
}

#[cfg(not(feature = "unsigned-review"))]
fn run_and_sign(node: &Path, session: &Path, party: usize, statement: &Statement) -> Result<()> {
    verify_package(node)?;
    let seed = read_private(&node.join("receipt.seed"), 32)?;
    let (public, secret) = ml_dsa_65::KG::keygen_from_seed(seed.as_slice().try_into()?);
    drop(seed);
    if public.into_bytes() != statement.roster[party] {
        return Err("local signing key does not match the enrolled participant".into());
    }
    run_arithmetic(node, session, party, statement)?;
    reserve_nullifier(node, statement)?;

    let mut randomness = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut randomness[..]).map_err(|_| "node RNG unavailable")?;
    let signature = secret
        .try_sign_with_seed(&randomness, &statement.digest, CONTEXT)
        .map_err(|_| "node receipt signing failed")?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(session.join("qualified.sig"))?;
    file.write_all(&signature)?;
    file.sync_all()?;
    File::open(session)?.sync_all()?;
    println!("party={party} arithmetic_qualification_signed");
    Ok(())
}

#[cfg(feature = "unsigned-review")]
fn unsigned_scope(node: &Path, session: &Path) -> Result<()> {
    let root = node.parent().ok_or("missing review root")?;
    if root.parent() != Some(Path::new("/tmp"))
        || !root
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("nov-unsigned-review-"))
    {
        return Err("requires an isolated temporary review directory".into());
    }
    private_dir(root)?;
    for path in [
        node.join("receipt.seed"),
        session.join("qualified.sig"),
        session.join("receipts"),
    ] {
        if !matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            return Err("signing or receipt artifacts are forbidden".into());
        }
    }
    Ok(())
}

#[cfg(all(feature = "unsigned-review", not(feature = "lab-review")))]
fn local_only(peers: &[u8]) -> Result<()> {
    let mut ports = std::collections::BTreeSet::new();
    for line in std::str::from_utf8(peers)?.split_terminator('\n') {
        let endpoint: std::net::SocketAddrV4 = line.parse()?;
        if *endpoint.ip() != std::net::Ipv4Addr::LOCALHOST
            || endpoint.to_string() != line
            || endpoint.port() == 0
            || !ports.insert(endpoint.port())
        {
            return Err("only distinct IPv4 loopback endpoints are permitted".into());
        }
    }
    if ports.len() != PARTIES || !peers.ends_with(b"\n") {
        return Err("need exactly four loopback parties".into());
    }
    Ok(())
}

// Embed the same offline cross-inventory checker. No mutable script
// search path and no run-time dependency on a Python package directory.
#[cfg(feature = "lab-review")]
fn lab_preflight(node: &Path, session: &Path, party: usize) -> Result<[u8; 32]> {
    use novovm_protocol::private_nov_k13 as suite;
    let id = session.file_name().ok_or("session name")?;
    let supplied = std::env::args_os().nth(4).ok_or("missing lab pin")?;
    decode_id(supplied.to_str().ok_or("invalid lab pin")?)?;
    let mut exe = Sha256::new();
    std::io::copy(&mut File::open("/proc/self/exe")?, &mut exe)?;
    let mut program = Sha256::new();
    for line in MANIFEST.lines() {
        program.update(line.as_bytes());
        program.update(b"\n");
    }
    let script = concat!(
        "__name__='_lab_embedded'\n",
        include_str!("../../mpc/preflight_isolated_peers.py"),
        "\ncheck_peers=check\n",
        include_str!("../../mpc/preflight_rep4_inventory.py"),
        "\n",
        include_str!("../../mpc/lab_scope.py")
    );
    let out = Command::new("/usr/bin/python3")
        .env_clear()
        .args(["-I", "-S", "-B", "-c", script])
        .arg(node)
        .arg(id)
        .arg(supplied)
        .arg(party.to_string())
        .arg(std::str::from_utf8(suite::FRAME)?)
        .arg(suite::MAX_PATH_DEPTH.to_string())
        .arg(std::str::from_utf8(suite::SPEND_CONTEXT)?)
        .arg(format!("{:x}", program.finalize()))
        .arg(format!("{:x}", exe.finalize()))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err("independent lab approval or inventory rejected".into());
    }
    decode_id(std::str::from_utf8(&out.stdout)?.trim_end())
}

pub fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().ok_or("missing qualify or verify mode")?;
    #[cfg(feature = "lab-review")]
    if mode != "inspect-lab" && mode != "review-lab" {
        return Err("lab-only unsigned inspection or review required".into());
    }
    #[cfg(all(feature = "unsigned-review", not(feature = "lab-review")))]
    if mode != "inspect-local" && mode != "review-local" {
        return Err("only unsigned local inspection or review allowed".into());
    }
    let node = PathBuf::from(args.next().ok_or("missing private node directory")?);
    let id = args.next().ok_or("missing session identifier")?;
    let id = id.to_str().ok_or("invalid session identifier")?;
    #[cfg(feature = "lab-review")]
    let _ = args.next().ok_or("missing approved plan digest")?;
    if args.next().is_some() {
        return Err("unexpected commands or arguments".into());
    }
    private_dir(&node)?;
    let node = node.canonicalize()?;
    let party = match node.file_name().and_then(|name| name.to_str()) {
        Some("rep4-party-0") => 0,
        Some("rep4-party-1") => 1,
        Some("rep4-party-2") => 2,
        Some("rep4-party-3") => 3,
        _ => return Err("the enrolled node directory must identify one of parties 0–3".into()),
    };
    let session_id = decode_id(id)?;
    let sessions = node.join("sessions");
    private_dir(&sessions)?;
    let session = sessions.join(id);
    private_dir(&session)?;
    #[cfg(feature = "unsigned-review")]
    unsigned_scope(&node, &session)?;
    #[cfg(feature = "lab-review")]
    lab_preflight(&node, &session, party)?;
    let statement = read_statement(&node, &session, session_id, party)?;
    #[cfg(feature = "unsigned-review")]
    {
        if statement.pinned.is_none() {
            return Err("unsigned review requires U32Q".into());
        }
        verify_package(&node)?;
        if mode == "inspect-local" || mode == "inspect-lab" {
            println!("review_pins_only=true packet_checked=false mpc=false admission=false");
            return Ok(());
        }
    }
    check_packet_if_uca32(&node, &session, &statement)?;
    #[cfg(feature = "unsigned-review")]
    {
        run_arithmetic(&node, &session, party, &statement)?;
        println!("arithmetic_only=true signatures=0 reservations=0 admission=false");
        Ok(())
    }
    #[cfg(not(feature = "unsigned-review"))]
    match mode.to_str() {
        Some("qualify") => run_and_sign(&node, &session, party, &statement),
        Some("verify") => release_verified(&session, &statement),
        _ => Err("expected qualify or verify mode".into()),
    }
}

// Check the seat at the common arithmetic boundary, including unsigned runs.
// Only public key material leaves OpenSSL. The private file travels by FD.
fn transport_public(file: File, args: &[&str]) -> Result<Vec<u8>> {
    let result = Command::new("/usr/bin/openssl")
        .env_clear()
        .args(args)
        .stdin(file)
        .stderr(Stdio::null())
        .output()?;
    if !result.status.success() || result.stdout.is_empty() {
        return Err("invalid Rep4 transport credential".into());
    }
    Ok(result.stdout)
}

fn check_transport(node: &Path, party: usize, statement: &Statement) -> Result<()> {
    if party >= PARTIES
        || node.file_name() != Some(std::ffi::OsStr::new(&format!("rep4-party-{party}")))
    {
        return Err("transport seat does not match node".into());
    }
    if Sha256::digest(&*read_private(&node.join("peers.txt"), 1024)?)[..] != statement.peer_hash {
        return Err("peer file changed after review".into());
    }
    let dir = node.join("Player-Data");
    private_dir(&dir)?;
    let mine = format!("P{party}.key");
    let mut allowed = vec![mine.clone()];
    let own = transport_public(
        private_file(&dir.join(mine), 8192)?,
        &["pkey", "-passin", "pass:", "-pubout"],
    )?;
    let own = own
        .strip_suffix(b"-----END PUBLIC KEY-----\n")
        .ok_or("malformed local transport public key")?;
    let mut seen = Vec::new();
    for (index, pin) in statement.transport.iter().enumerate() {
        let path = dir.join(format!("P{index}.pem"));
        let mut file = private_file(&path, 8192)?;
        let mut digest = Sha256::new();
        std::io::copy(&mut file, &mut digest)?;
        if digest.finalize()[..] != *pin {
            return Err("transport certificate changed after review".into());
        }
        std::io::Seek::rewind(&mut file)?;
        let pem = transport_public(
            file,
            &[
                "x509",
                "-noout",
                "-subject_hash",
                "-subject_hash_old",
                "-subject",
                "-nameopt",
                "RFC2253",
                "-pubkey",
                "-checkend",
                "0",
            ],
        )?;
        let mut info = std::str::from_utf8(&pem)?.splitn(3, '\n');
        let cert = format!("P{index}.pem");
        allowed.push(cert.clone());
        for required in [true, false] {
            let hash = info.next().ok_or("missing transport CA hash")?;
            if hash.len() != 8 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("invalid transport CA hash".into());
            }
            let alias = format!("{hash}.0");
            let link = dir.join(&alias);
            if required || link.symlink_metadata().is_ok() {
                if fs::read_link(link)? != Path::new(&cert) {
                    return Err("transport trust link redirected".into());
                }
                allowed.push(alias);
            }
        }
        let (subject, rest) = info
            .next()
            .ok_or("missing certificate identity")?
            .split_once('\n')
            .ok_or("missing transport subject")?;
        let (key, _) = rest
            .split_once("-----END PUBLIC KEY-----\n")
            .ok_or("missing public key")?;
        if subject != format!("subject=CN=P{index}")
            || !key.starts_with("-----BEGIN PUBLIC KEY-----\n")
            || (index == party && own != key.as_bytes())
            || seen.contains(&Sha256::digest(key.as_bytes()))
        {
            return Err("invalid or repeated transport identity".into());
        }
        seen.push(Sha256::digest(key.as_bytes()));
    }
    for entry in fs::read_dir(&dir)? {
        let name = entry?.file_name();
        if !allowed.iter().any(|item| name == item.as_str()) {
            return Err("unreviewed Rep4 transport file".into());
        }
    }
    Ok(())
}

fn run_arithmetic(node: &Path, session: &Path, party: usize, statement: &Statement) -> Result<()> {
    // Player-Data is shared across sessions of one seat. Serialize only
    // that directory. Any stale memory file must fail preflight untouched.
    let seat = File::open(node.join("Player-Data"))?;
    seat.try_lock()?;
    check_transport(node, party, statement)?;
    let state = read_private(&node.join("state.shares"), (STATE_WORDS * 22) as u64)?;
    let proposal = read_private(
        &session.join("payment.shares"),
        (2 * PAYMENT_WORDS * 22) as u64,
    )?;
    // Never reconstruct the authorization from the transaction proposal.
    let reviewed = node.join("reviewed");
    private_dir(&reviewed)?;
    let approval = read_private(
        &reviewed
            .join(session.file_name().ok_or("invalid session")?)
            .with_extension("approval"),
        (2 * APPROVAL_WORDS * 22) as u64,
    )?;
    #[cfg(feature = "lab-review")]
    {
        let approved = lab_preflight(node, session, party)?;
        if Sha256::digest(&*approval)[..] != approved {
            return Err("unapproved lab witness".into());
        }
        let sid = decode_id(
            session
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or("invalid session")?,
        )?;
        let fresh = read_statement(node, session, sid, party)?;
        if fresh.digest != statement.digest || fresh.pinned != statement.pinned {
            return Err("review changed during preflight".into());
        }
        check_packet_if_uca32(node, session, &fresh)?;
        verify_package(node)?;
    }
    let scratch = stage_input(session, party, statement, &state, &proposal, &approval)?;
    drop(approval);
    drop(state);
    drop(proposal);
    // Consumed attempts are retained across process or host restarts.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(session.join("attempted"))?
        .sync_all()?;
    File::open(session)?.sync_all()?;
    let output = Command::new("/usr/bin/timeout")
        .env_clear()
        .current_dir(node)
        .args(["--kill-after=1s", "12s", "bin/Linux-adx/rep4-ring-party.x"])
        .arg(party.to_string())
        .args([
            "hidden_query_joint",
            "-m",
            "empty",
            "-ip",
            "peers.txt",
            "-IF",
        ])
        .arg(session.join("runtime"))
        .args(["-OF", "."])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    drop(scratch);
    // This pinned runtime still writes both files in empty-memory mode.
    // Only remove outputs absent at preflight, under the seat lock.
    let data = node.join("Player-Data");
    for kind in ["R4R", "B"] {
        let path = data.join(format!("Memory-{kind}-P{party}"));
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() && m.nlink() == 1 && m.uid() == seat.metadata()?.uid() => {
                fs::remove_file(path)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err("unexpected Rep4 runtime memory file".into()),
        }
    }
    seat.sync_all()?;
    let output = output?;
    if !output.status.success() {
        return Err("local Rep4 participant failed or timed out".into());
    }
    let output = std::str::from_utf8(&output.stdout)?;
    let mut lines = output.lines().filter(|line| line.starts_with("joint "));
    let result = lines
        .next()
        .ok_or("the local Rep4 runtime did not open a result")?;
    if lines.next().is_some() {
        return Err("multiple local Rep4 results".into());
    }
    let header = statement
        .digest
        .chunks_exact(4)
        .map(|word| Ok(u32::from_be_bytes(word.try_into().unwrap())));
    let words = result
        .strip_prefix("joint 1 ")
        .ok_or("Rep4 rejected this statement")?
        .split_ascii_whitespace()
        .map(str::parse::<u32>);
    if !words.eq(header) {
        return Err("local Rep4 result does not match this statement".into());
    }

    Ok(())
}

#[cfg(not(feature = "unsigned-review"))]
fn reserve_nullifier(node: &Path, statement: &Statement) -> Result<()> {
    let reservations = node.join("reservations");
    private_dir(&reservations)?;
    let mut nullifier = String::with_capacity(64);
    for byte in statement.nullifier {
        write!(nullifier, "{byte:02x}")?;
    }
    let mut record = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(reservations.join(nullifier))
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => "this public nullifier is already reserved".into(),
            _ => Box::<dyn std::error::Error>::from(error),
        })?;
    record.write_all(&statement.digest)?;
    record.sync_all()?;
    File::open(&reservations)?.sync_all()?;

    Ok(())
}

#[cfg(all(test, not(feature = "unsigned-review")))]
#[path = "../../mpc/host-review/checks.rs"]
mod checks;

// The pinned effect alone is not a packet, and the MPC header tail must
// agree with the actual nullifier and all ordered commitments. Check at
// both signing and receipt verification, before reserving any nullifier.
fn check_packet_if_uca32(node: &Path, session: &Path, statement: &Statement) -> Result<()> {
    let Some((pin, _, binding)) = &statement.pinned else {
        return Ok(());
    };
    let rules = exact::<72>(&node.join("uca32-parent-rules.bin"))?;
    let packet = read_private(&session.join("transaction.bin"), 1024 * 1024)?;
    check_packet(pin, binding, &rules, &packet)
}

fn check_packet(
    pin: &[u8; rep4::PIN_BYTES],
    binding: &[u8; REVIEW_BYTES],
    rules: &[u8; 72],
    packet: &[u8],
) -> Result<()> {
    use novovm_protocol::{private_nov::PrivateNovTransactionV1, private_nov_k13};
    if !private_nov_k13::UCA32 || Sha256::digest(packet)[..] != binding[..32] {
        return Err("UCA32 packet digest mismatch".into());
    }
    let tx = PrivateNovTransactionV1::decode(packet, 1024 * 1024)?;
    check_transition(pin, rules, &tx.public)?;
    if tx
        .recovery_ciphertexts
        .iter()
        .any(|c| c.len() != 137 || !c.starts_with(b"NVNREC01"))
    {
        return Err("unexpected UCA32 recovery format".into());
    }
    let auth = private_nov_k13::Authorization::decode(tx.proof)?;
    let message = private_nov_k13::statement(&tx.public, rules[40..].try_into()?, auth.public_key)?;
    if message != binding[32..128] {
        return Err("UCA32 reviewed statement mismatch".into());
    }
    let signer = ml_dsa_65::PublicKey::try_from_bytes(*auth.public_key)
        .map_err(|_| "invalid UCA32 one-time public key")?;
    if !signer.verify(&message, auth.signature, private_nov_k13::SPEND_CONTEXT) {
        return Err("invalid UCA32 one-time signature".into());
    }
    Ok(())
}

fn check_transition(
    pin: &[u8; rep4::PIN_BYTES],
    rules: &[u8; 72],
    public: &novovm_protocol::private_nov::PrivateNovPublicInputsV1,
) -> Result<()> {
    public.digest()?;
    if pin[40..44] != rep4::PROFILE
        || public.chain_id.to_be_bytes() != pin[..8]
        || public.genesis != pin[8..40]
        || public.anchor_height.to_be_bytes() != rules[..8]
        || public.anchor_block_hash != pin[CHAIN_BYTES..CHAIN_BYTES + 32]
        || public.anchor_state_root != pin[CHAIN_BYTES + 32..PARENT_END]
        || public.effect_contract != rules[8..40]
        || rules[40..] == [0; 32]
        || public.nullifiers.len() != 1
        || public.nullifiers[0] != pin[EFFECT_END..NULLIFIER_END]
        || public.outputs.len() != 3
        || public
            .outputs
            .iter()
            .zip(pin[NULLIFIER_END..STATEMENT_SIZE].chunks_exact(32))
            .any(|(out, expected)| out.note_commitment != expected)
    {
        return Err("UCA32 packet differs from the reviewed transition".into());
    }
    Ok(())
}
