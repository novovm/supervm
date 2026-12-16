"""Pinned TESTSCAN relation. Only used by the local comparison driver."""


def adapt(name, source, swap):
    if name == "hpke_kdf":
        start = source.index("pub(super) fn recovery_key_nonce(")
        end = source.index("    const SUITE:", start)
        source = (
            source[:start]
            + """pub(super) fn recovery_key_nonce(
    sha: &mut Sha256Region<'_, '_>,
    shared: &Block,
    aad: &[Byte; 40],
) -> Result<(Block, [Byte; 12], Block), Error> {
    let info = b"NOV/test/scan/exporter/v1".as_slice();
"""
            + source[end:]
        )
        return swap(
            source,
            "    Ok((key, std::array::from_fn(|i| nonce[i].clone())))",
            """
    // RFC 9180 sections 5.1 and 5.3. Both expands return a single SHA256 block.
    let exporter = expand(32, b"exp")?;
    let mut msg = [0, 32].iter().chain(SUITE).chain(b"sec")
        .chain(b"NOV/test/scan/note-blind/v1")
        .map(|&b| sha.fixed_byte(b)).collect::<Vec<_>>();
    msg.extend_from_slice(aad);
    msg.push(sha.fixed_byte(1));
    let blind = hmac(sha, Some(&exporter), &msg)?;
    Ok((key, std::array::from_fn(|i| nonce[i].clone()), blind))""",
        )
    if name == "hpke_poly1305":
        source = swap(
            source, "data.resize(144, zero.clone());", "assert_eq!(data.len(), 96);"
        )
        return swap(source, "[40u64, 81]", "[40u64, 48]")
    if name == "hpke_chacha":
        for old, new in (
            ("ciphertext: [Byte; 81]", "ciphertext: [Byte; 48]"),
            ("counter: [Word; 3]", "counter: [Word; 2]"),
            ("body: [Word; 21]", "body: [Word; 12]"),
            (
                "let mut padded = body.to_vec();\n        padded.resize(84, sha.fixed_byte(0));",
                "let padded = &body[1..49];",
            ),
            ("[0u32, 1, 2]", "[0u32, 1]"),
            ("ChaCha20 counter 0-2", "ChaCha20 counter 0-1"),
            (
                "Only the first 32, 64 and 17 bytes are consumed.",
                "Poly key then 48 encrypted bytes.",
            ),
            ("8 => 16,\n                        _ => 5,", "_ => 12,"),
            ("envelope: &[Byte; 137]", "envelope: &[Byte; 104]"),
        ):
            source = swap(source, old, new)
        return source
    if name == "hpke_recovery":
        source = swap(source, 'b"NVNREC01"', 'b"TESTSCAN"')
        source = swap(
            source,
            "                    assign_bytes(&mut sha, self.1)?,",
            "                    aad,",
        )
        return swap(
            source,
            """                let (key, nonce) = recovery_key_nonce(&mut sha, &shared)?;
                let body = assign_bytes(&mut sha, self.0)?;""",
            """                let aad = assign_bytes(&mut sha, self.1)?;
                let (key, nonce, blind) = recovery_key_nonce(&mut sha, &shared, &aad)?;
                let body = assign_bytes(&mut sha, self.0)?;
                // Tie the exact opening used by note and viewing claim to Export.
                for (a,b) in body[49..].iter().flatten().zip(blind.iter().flatten()) {
                    sha.constrain_equal(a,b)?;
                }""",
        )
    return source
