//! NOV public network. These are the signed H0 commitments, not discovery endpoints.
//! Genesis manifest SHA-256 f93ad18e19a092cba3f3d9aca9842327ebe3664f98c1ee08a3893d31e2bce6f4.
//! GENESIS is the signing domain used on the wire, distinct from the final commitment.
// H26 finalized the dedicated issuer. The UCA number labels the human review.
// Authorization derives only from the certified ML-DSA-65 primary reference.
pub const TECHNICAL_DIRECTOR_UCA: &str = "3012600";
pub const TECHNICAL_DIRECTOR_KEY_REF: [u8; 32] = [
    0x90, 0x45, 0x48, 0x4a, 0xd6, 0x71, 0x46, 0xd3, 0x10, 0x93, 0x02, 0xb4, 0x7e, 0xda, 0xf7, 0x35,
    0xe0, 0x39, 0x45, 0x00, 0xb8, 0xae, 0xad, 0x13, 0x5b, 0x22, 0x5d, 0xc2, 0xb8, 0x18, 0xb9, 0x95,
];

const PUBLIC_CHAIN: u64 = 4_342_385_803_560_443;
const PUBLIC_GENESIS: [u8; 32] = [
    0x83, 0x1e, 0x49, 0x7a, 0x8e, 0xce, 0xec, 0x46, 0xc0, 0xf5, 0x62, 0xd4, 0x34, 0x05, 0x4e, 0x3b,
    0x0d, 0x09, 0xe2, 0x4d, 0xf8, 0x56, 0x72, 0xcf, 0x62, 0x6b, 0x6f, 0x2f, 0x9f, 0x88, 0xbc, 0xfe,
];
pub const PROTOCOL: [u8; 32] = [
    0x33, 0x50, 0xb7, 0x8d, 0x77, 0xd7, 0x8f, 0xc4, 0xeb, 0xf2, 0x4f, 0x2c, 0xaf, 0x32, 0x48, 0x81,
    0x13, 0xa9, 0x83, 0xf1, 0x7c, 0x3a, 0xb2, 0x88, 0x9f, 0xd8, 0x47, 0xf1, 0x3c, 0x79, 0x70, 0xef,
];
const PUBLIC_INITIAL_ROOT: [u8; 32] = [
    0x12, 0xb2, 0x9f, 0x15, 0x22, 0x70, 0x83, 0x71, 0x4f, 0xa6, 0xd1, 0x04, 0x9b, 0x9c, 0xd6, 0xb8,
    0xdc, 0xfc, 0x27, 0x5a, 0x53, 0xfd, 0x0a, 0xe7, 0xe0, 0xe4, 0x80, 0x9e, 0x35, 0xff, 0x3d, 0xbd,
];
const PUBLIC_FINAL_COMMITMENT: [u8; 32] = [
    0xa6, 0xef, 0x4c, 0xb2, 0x88, 0x1b, 0x1e, 0xa7, 0x77, 0x68, 0x75, 0x43, 0xf1, 0x89, 0x1b, 0x6c,
    0x69, 0x12, 0x62, 0x92, 0x6d, 0xcd, 0x55, 0xc6, 0xac, 0xe6, 0x5f, 0x40, 0x54, 0x92, 0x58, 0xbe,
];
const PUBLIC_VALIDATOR_SET: [u8; 32] = [
    0x8b, 0xdc, 0xf3, 0x76, 0x2a, 0x6a, 0xad, 0x7a, 0x2c, 0x1b, 0x6b, 0x2d, 0x02, 0x58, 0xa9, 0xfb,
    0x7e, 0x17, 0x37, 0x1e, 0xeb, 0xb5, 0x98, 0x3a, 0xcd, 0x2b, 0xbd, 0xc6, 0x02, 0x62, 0xbc, 0x97,
];
const PUBLIC_TRANSPORT_BINDINGS: [u8; 32] = [
    0x50, 0xa3, 0x92, 0x13, 0x54, 0x7f, 0x21, 0x8e, 0x22, 0x33, 0x8f, 0x25, 0xd2, 0x15, 0x2b, 0xd8,
    0x87, 0x43, 0x96, 0xb0, 0x24, 0x23, 0x8c, 0x6d, 0xb3, 0x3b, 0xc6, 0x4c, 0xbb, 0x76, 0x0e, 0xfc,
];

// Domain::economic_domain from the same verified public H0. Used for planning
// only. Execution independently derives the domain from authenticated state.
const PUBLIC_ECONOMY: [u8; 32] = [
    0x78, 0xa0, 0xaf, 0x5c, 0xa0, 0x68, 0x70, 0x0e, 0x8e, 0xfc, 0xc4, 0xeb, 0xa5, 0xef, 0xb2, 0xd0,
    0x36, 0x6a, 0x98, 0x01, 0xe0, 0xe3, 0x6e, 0x7d, 0x7b, 0x40, 0x22, 0x1e, 0xe4, 0x08, 0x9f, 0x19,
];

// A qualification build gets exactly one independently approved V4 network.
// No runtime switch, no additional accepted genesis, no protocol override.
#[cfg(feature = "consensus-qualification")]
const ISOLATED_CHAIN: Option<&str> = option_env!("NOVOVM_ISOLATED_V4_CHAIN");
#[cfg(not(feature = "consensus-qualification"))]
const ISOLATED_CHAIN: Option<&str> = None;

pub const ISOLATED_V4: bool = ISOLATED_CHAIN.is_some();
pub const CHAIN_ID: u64 = match ISOLATED_CHAIN {
    None => PUBLIC_CHAIN,
    Some(text) => {
        let Ok(chain) = u64::from_str_radix(text, 10) else {
            panic!("invalid isolated V4 chain ID")
        };
        assert!(
            chain != 0
                && chain != PUBLIC_CHAIN
                && chain != 7_875_411_804
                && text.as_bytes()[0].is_ascii_digit()
                && text.as_bytes()[0] != b'0'
        );
        chain
    }
};

const fn pin(public: [u8; 32], value: Option<&str>) -> [u8; 32] {
    if !ISOLATED_V4 {
        assert!(
            !cfg!(feature = "consensus-qualification") || value.is_none(),
            "incomplete isolated V4 domain"
        );
        return public;
    }
    let Some(text) = value else {
        panic!("missing isolated V4 commitment")
    };
    let bytes = text.as_bytes();
    assert!(bytes.len() == 64);
    let mut out = [0; 32];
    let mut different = false;
    let mut nonzero = false;
    let mut i = 0;
    while i < 64 {
        let n = match bytes[i] {
            b'0'..=b'9' => bytes[i] - b'0',
            b'a'..=b'f' => bytes[i] - b'a' + 10,
            _ => panic!("expected lowercase SHA-256 hex"),
        };
        out[i / 2] = (out[i / 2] << 4) | n;
        if i % 2 == 1 {
            different |= out[i / 2] != public[i / 2];
            nonzero |= out[i / 2] != 0;
        }
        i += 1;
    }
    assert!(different && nonzero);
    out
}

pub const GENESIS: [u8; 32] = pin(PUBLIC_GENESIS, option_env!("NOVOVM_ISOLATED_V4_GENESIS"));
pub const INITIAL_ROOT: [u8; 32] = pin(
    PUBLIC_INITIAL_ROOT,
    option_env!("NOVOVM_ISOLATED_V4_INITIAL_ROOT"),
);
pub const FINAL_COMMITMENT: [u8; 32] = pin(
    PUBLIC_FINAL_COMMITMENT,
    option_env!("NOVOVM_ISOLATED_V4_FINAL_COMMITMENT"),
);
pub const VALIDATOR_SET: [u8; 32] = pin(
    PUBLIC_VALIDATOR_SET,
    option_env!("NOVOVM_ISOLATED_V4_VALIDATOR_SET"),
);
pub const TRANSPORT_BINDINGS: [u8; 32] = pin(
    PUBLIC_TRANSPORT_BINDINGS,
    option_env!("NOVOVM_ISOLATED_V4_TRANSPORT_BINDINGS"),
);
pub const ECONOMY: [u8; 32] = pin(PUBLIC_ECONOMY, option_env!("NOVOVM_ISOLATED_V4_ECONOMY"));

/// Supply the recomputed validator and transport commitments, never peer claims.
pub fn matches_genesis(
    chain: u64,
    genesis: [u8; 32],
    protocol: [u8; 32],
    validators: [u8; 32],
    transport: [u8; 32],
) -> bool {
    chain == CHAIN_ID
        && genesis == GENESIS
        && protocol == PROTOCOL
        && validators == VALIDATOR_SET
        && transport == TRANSPORT_BINDINGS
}

/// Same eligibility filter for actual observed UDP endpoints and address grouping.
pub fn is_public_observed_endpoint_v2(address: std::net::SocketAddr) -> bool {
    if address.port() == 0 {
        return false;
    }
    match address {
        std::net::SocketAddr::V4(address) => {
            let [a, b, c, _] = address.ip().octets();
            !(address.ip().is_private()
                || address.ip().is_link_local()
                || matches!(a, 0 | 127 | 224..=255)
                || a == 100 && (64..=127).contains(&b)
                || a == 192 && matches!((b, c), (0, 0 | 2) | (88, 99))
                || a == 198 && (matches!(b, 18 | 19) || (b, c) == (51, 100))
                || a == 203 && (b, c) == (0, 113))
        }
        std::net::SocketAddr::V6(address) => {
            let [a, b, ..] = address.ip().segments();
            address.scope_id() == 0
                && address.flowinfo() == 0
                && (0x2000..=0x3fff).contains(&a)
                && (a, b) != (0x2001, 0x0db8)
                && !(a == 0x3fff && b < 0x1000)
                && !(a == 0x2001 && b < 0x0200)
                && a != 0x2002
        }
    }
}

#[test]
fn same_chain_number_cannot_select_another_history_or_authority() {
    let check = |id, [g, p, v, t]: [[u8; 32]; 4]| matches_genesis(id, g, p, v, t);
    let pins = [GENESIS, PROTOCOL, VALIDATOR_SET, TRANSPORT_BINDINGS];
    assert!(check(CHAIN_ID, pins));
    assert_eq!(
        check(
            PUBLIC_CHAIN,
            [
                PUBLIC_GENESIS,
                PROTOCOL,
                PUBLIC_VALIDATOR_SET,
                PUBLIC_TRANSPORT_BINDINGS
            ]
        ),
        !ISOLATED_V4
    );
    assert_eq!(ECONOMY == PUBLIC_ECONOMY, !ISOLATED_V4);
    assert_eq!(INITIAL_ROOT == PUBLIC_INITIAL_ROOT, !ISOLATED_V4);
    assert_eq!(FINAL_COMMITMENT == PUBLIC_FINAL_COMMITMENT, !ISOLATED_V4);
    assert!(!check(CHAIN_ID.wrapping_add(1), pins));
    for index in 0..pins.len() {
        let mut other = pins;
        other[index][0] ^= 1;
        assert!(!check(CHAIN_ID, other));
    }
}
