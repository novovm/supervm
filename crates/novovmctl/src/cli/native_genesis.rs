use clap::{ArgGroup, Args, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Args)]
#[command(
    about = "Original offline genesis preparation, protected approval and explicit initial-store creation; never starts a node or service"
)]
pub struct NativeGenesisArgs {
    #[command(subcommand)]
    pub command: NativeGenesisCommand,
}

#[derive(Debug, Subcommand)]
pub enum NativeGenesisCommand {
    /// Observe the original and economic genesis commitments without opening a runtime or store.
    ProtocolCommitment,
    /// Assemble an unsigned 200 million NOV economic genesis from reviewed public inputs.
    AssembleEconomic(AssembleEconomicArgs),
    /// Review the manifest and optionally select one original approval transcript.
    Prepare(PrepareArgs),
    /// Sign one reviewed original approval with its protected purpose key; public output only.
    Approve(ApproveArgs),
    /// Create a founder's recovery phrase in the current local owner's protected custody.
    FounderCreate(FounderCreateArgs),
    /// Derive the founder's public root from local protected recovery custody.
    FounderPublic(FounderPublicArgs),
    /// Sign an offline height-one enrollment from approved genesis and protected device/receiving keys.
    FounderEnrollment(FounderEnrollmentArgs),
    /// Prepare or sign a node's ordinary UCA and receiving-account enrollment offline.
    NodeEnrollment(NodeEnrollmentArgs),
    /// Reopen the protected wallet packet and independently verify it at the certified H1.
    #[cfg(all(windows, feature = "iroh-transport"))]
    VerifyFirstReward(VerifyFirstRewardArgs),
    /// Verify independent identity/asset approvals and derive review-only startup material; not launch approval.
    VerifyApprovals(VerifyArgs),
    /// Create initial persistent content from a fully approved original node configuration, without networking or votes.
    Initialize(InitializeArgs),
}

#[derive(Debug, Args)]
pub struct AssembleEconomicArgs {
    /// Public economic genesis input, including validator keys, explicit policy and timestamp.
    #[arg(long)]
    pub input: PathBuf,
    /// Exclusively create the unsigned manifest for the original approval workflow.
    #[arg(long)]
    pub output: PathBuf,
}

#[derive(Debug, Args)]
pub struct InitializeArgs {
    /// Original native_execution_tick ResidentConfig with all three approved initialization pins.
    #[arg(long)]
    pub config: PathBuf,
    /// Independently verified SHA-256 of the exact configured AOEM library.
    #[arg(long)]
    pub library_sha256: String,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("approval_custody").required(true).args(["key_file", "recovery_stdin", "recovery_file"])))]
pub struct ApproveArgs {
    /// Public manifest reviewed by the holder; no state is initialized.
    #[arg(long)]
    pub manifest: PathBuf,
    /// Independently reviewed canonical signing domain, exactly 64 lowercase hex characters.
    #[arg(long)]
    pub expected_domain: String,
    /// Exact subject index from this manifest's prepare output.
    #[arg(long)]
    pub approval_index: usize,
    /// Absolute protected key path. Purpose, chain and public key must match the subject.
    #[arg(long)]
    pub key_file: Option<PathBuf>,
    /// Read the economic founder's recovery phrase from a protected non-interactive input stream.
    #[arg(long)]
    pub recovery_stdin: bool,
    /// Absolute owner-protected custody file created by founder-create.
    #[arg(long)]
    pub recovery_file: Option<PathBuf>,
    /// Explicit trusted AOEM library; original ABI/manifest checks remain enabled.
    #[arg(long)]
    pub library: PathBuf,
    /// Independently verified SHA-256 of this exact platform library.
    #[arg(long)]
    pub library_sha256: String,
    /// Exclusively create a public one-element original approval array; never overwrite.
    #[arg(long)]
    pub output: PathBuf,
}

#[derive(Debug, Args)]
pub struct FounderRuntimeArgs {
    /// Explicit trusted AOEM library.
    #[arg(long)]
    pub library: PathBuf,
    /// Independently verified SHA-256 of the library.
    #[arg(long)]
    pub library_sha256: String,
}

#[derive(Debug, Args)]
pub struct FounderCreateArgs {
    #[command(flatten)]
    pub runtime: FounderRuntimeArgs,
    /// Exclusively create this absolute owner-protected recovery file.
    #[arg(long)]
    pub recovery_file: PathBuf,
}

#[derive(Debug, Args)]
pub struct FounderPublicArgs {
    #[command(flatten)]
    pub runtime: FounderRuntimeArgs,
    /// Read this owner-protected file or, when omitted, use non-interactive stdin.
    #[arg(long)]
    pub recovery_file: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct FounderEnrollmentArgs {
    /// Same verified public H0 evidence used by the four validators.
    #[arg(long)]
    pub private_issuance: PathBuf,
    /// Independently reviewed root from verify-approvals.
    #[arg(long)]
    pub expected_initial_root: String,
    /// The reviewed economic genesis manifest.
    #[arg(long)]
    pub manifest: PathBuf,
    /// All final public identity and asset approvals for this economic genesis.
    #[arg(long)]
    pub approvals: PathBuf,
    /// Independently reviewed canonical signing domain.
    #[arg(long)]
    pub expected_domain: String,
    /// Transport owner signs the verified H1 intent only. No founder or asset credentials.
    #[arg(long, requires = "device_key_file", conflicts_with_all = ["receiving_key_file", "recovery_file", "device_signature"])]
    pub device_only: bool,
    /// Protected transport key. Never move it between operating-system accounts.
    #[arg(
        long,
        required_unless_present = "device_signature",
        conflicts_with = "device_signature"
    )]
    pub device_key_file: Option<PathBuf>,
    /// Detached ML-DSA-65 signature from --device-only for this exact H1.
    #[arg(long)]
    pub device_signature: Option<PathBuf>,
    /// Asset-management key under the founder's custody.
    #[arg(long, required_unless_present = "device_only")]
    pub receiving_key_file: Option<PathBuf>,
    #[command(flatten)]
    pub founder: FounderPublicArgs,
    /// Exclusively write the signed enrollment.
    #[arg(long)]
    pub output: PathBuf,
}

#[derive(Debug, Args)]
pub struct NodeEnrollmentArgs {
    /// Approved treasury asset account (64 lowercase hex digits). Checked against finalized supply.
    #[arg(long)]
    pub treasury_account: String,
    /// Verified installed discovery profile for the economic network.
    #[arg(long)]
    pub profile: PathBuf,
    /// Independently pinned SHA-256 of the installed profile.
    #[arg(long)]
    pub profile_sha256: String,
    /// Optional absolute directory used for independently verified synchronization.
    #[arg(long)]
    pub state_dir: Option<PathBuf>,
    /// Local protected identity-purpose key.
    #[arg(long)]
    pub identity_key_file: PathBuf,
    /// Local protected transport-purpose key of the node.
    #[arg(long)]
    pub device_key_file: PathBuf,
    /// Local protected key for the node's independent NOV receiving account.
    #[arg(long)]
    pub receiving_key_file: PathBuf,
    /// First valid height from the public review. Retains the sponsor's original binding.
    #[arg(long)]
    pub valid_from_height: Option<u64>,
    /// Canonical signed fee authorization supplied by the independent payer or voucher holder.
    #[arg(long, requires = "output")]
    pub signed_sponsor: Option<PathBuf>,
    /// Exclusively write one signed enrollment. Omit to print its public fee binding for review.
    #[arg(long)]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct PrepareArgs {
    /// Public manifest JSON or a v3 header with bounded public pages; old genesis commitment zeroed.
    #[arg(long)]
    pub manifest: PathBuf,
    /// Select one subject from this manifest/domain's canonically ordered approval list.
    /// Omit to review only: no signing task or per-subject message is selected.
    #[arg(long)]
    pub approval_index: Option<usize>,
    /// First ordered approval subject to list; independent of the signing task.
    #[arg(long, default_value_t = 0)]
    pub approval_offset: usize,
    /// Listing page size, 1..=128; not a total-account limit.
    #[arg(long, default_value_t = 64)]
    pub approval_limit: usize,
}

#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Public H0 statement, controller-signed claims, pair and delivery proofs. No secrets.
    #[arg(long)]
    pub private_issuance: Option<PathBuf>,
    #[command(flatten)]
    pub input: PrepareArgs,
    /// Public UcaGenesisApprovalV2 signatures for identity, asset management and configured recovery subjects.
    #[arg(long)]
    pub approvals: PathBuf,
    /// Independently reviewed domain, exactly 64 lowercase hex characters.
    #[arg(long)]
    pub expected_domain: String,
    /// Explicit trusted AOEM library; original ABI/manifest checks remain enabled.
    #[arg(long)]
    pub library: PathBuf,
    /// Independently verified package library SHA-256, not a self-trusted auto pin.
    #[arg(long)]
    pub library_sha256: String,
    /// Exclusively create bounded public initialization pages and return a small
    /// startup fragment referencing them. No database or service is modified.
    #[arg(long)]
    pub initialization_pages_dir: Option<PathBuf>,
    /// Public NOVONET bootstrap contacts and the approved bundled AOEM path/digest.
    #[arg(long, requires = "discovery_output")]
    pub discovery_input: Option<PathBuf>,
    /// Exclusively write the installed client profile after verifying the economic genesis.
    #[arg(long, requires = "discovery_input")]
    pub discovery_output: Option<PathBuf>,
}

#[cfg(all(windows, feature = "iroh-transport"))]
#[derive(Debug, Args)]
pub struct VerifyFirstRewardArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub profile_sha256: String,
    #[arg(long)]
    pub state_dir: PathBuf,
    /// Locally reviewed signed NUIR06 and its independently retained digest.
    #[arg(long)]
    pub reviewed_request: PathBuf,
    #[arg(long)]
    pub request_sha256: String,
    /// Original DPAPI-protected NUIR08. Pin the complete unsealed bytes.
    #[arg(long)]
    pub sealed_reward: PathBuf,
    #[arg(long)]
    pub packet_sha256: String,
}
