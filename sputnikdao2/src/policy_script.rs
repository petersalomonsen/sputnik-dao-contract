//! A policy written in JavaScript, on top of the votes.
//!
//! The script can only make the DAO stricter. It is asked when the votes have approved a
//! proposal, and answers which accounts must be among the approvals, and how long to wait
//! from when the votes passed. The rules in this file can not be changed by the script.
//!
//! Only the source of the script is stored, never the bytecode, since the bytecode of one
//! QuickJS version can not be read by another one. A contract upgrade may bring another version.
//! Everything here has storage keys of its own, outside of the contract state, so that the
//! contract can be upgraded from and to versions without policy scripts.

use near_sdk::json_types::U64;

use crate::policy::Policy;
use crate::proposals::Vote;
use crate::*;

const SCRIPT_KEY: &[u8] = b"POLICY_SCRIPT";
const PASSED_KEY: &[u8] = b"POLICY_SCRIPT_PASSED";
const APPROVED_UPGRADE_KEY: &[u8] = b"POLICY_SCRIPT_APPROVED_UPGRADE";
const NS: u64 = 1_000_000_000;
/// The factory answers within a few blocks. If that fails, there has to be a new proposal.
const APPROVED_UPGRADE_PERIOD: u64 = 60 * 60 * NS;
const DEFAULT_CHANGE_DELAY_SECONDS: u64 = 7 * 24 * 60 * 60;
/// Ten years. So that a mistyped number can not leave a proposal open forever, or make it impossible
/// to change the members, the policy, the script or the contract.
const MAX_DELAY_SECONDS: u64 = 10 * 365 * 24 * 60 * 60;

#[derive(Clone)]
#[near(serializers=[borsh, json])]
pub struct PolicyScript {
    /// JavaScript that defines `function policy(proposal)`.
    pub script: String,
    /// How long proposals that could get around the script have to wait.
    pub change_delay_seconds: u64,
    /// Accounts that can each stop such a proposal by voting to reject it. They need the
    /// permission to vote.
    pub guardians: Vec<AccountId>,
}

/// So that later versions of the contract can read what this one stored.
#[near(serializers=[borsh])]
enum VersionedPolicyScript {
    V1(PolicyScript),
}

/// The answer of the script.
#[derive(Debug, PartialEq, Default)]
#[near(serializers=[json])]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    pub approvals: Vec<AccountId>,
    pub delay_seconds: u64,
    /// Reject the proposal, whatever the rest of the answer is. This is final.
    #[serde(default)]
    pub reject: bool,
}

pub(crate) fn read_policy_script() -> Option<PolicyScript> {
    env::storage_read(SCRIPT_KEY).map(|data| {
        let VersionedPolicyScript::V1(script) =
            VersionedPolicyScript::try_from_slice(&data).expect("ERR_POLICY_SCRIPT_STATE");
        script
    })
}

/// Remember the code that an approved proposal upgrades to. It comes from the factory, and `update`
/// could otherwise not tell it from code that the factory sends without the DAO having asked.
pub(crate) fn approve_upgrade(code_hash: CryptoHash) {
    let data = near_sdk::borsh::to_vec(&(code_hash, env::block_timestamp())).unwrap();
    env::storage_write(APPROVED_UPGRADE_KEY, &data);
}

/// Hash of the code that the DAO is waiting for, if this is a call from the factory it asked.
pub(crate) fn approved_upgrade() -> Option<CryptoHash> {
    let data = env::storage_read(APPROVED_UPGRADE_KEY)?;
    let (code_hash, approved): (CryptoHash, u64) =
        BorshDeserialize::try_from_slice(&data).expect("ERR_POLICY_SCRIPT_STATE");
    (env::predecessor_account_id() == crate::upgrade::get_default_factory_id()
        && env::block_timestamp() <= approved.saturating_add(APPROVED_UPGRADE_PERIOD))
    .then_some(code_hash)
}

/// An approval is only good for one upgrade.
pub(crate) fn clear_approved_upgrade() {
    env::storage_remove(APPROVED_UPGRADE_KEY);
}

fn passed_key(proposal_id: u64) -> Vec<u8> {
    [PASSED_KEY, &proposal_id.to_le_bytes()].concat()
}

/// For proposals that are finished.
pub(crate) fn forget_passed_time(proposal_id: u64) {
    env::storage_remove(&passed_key(proposal_id));
}

/// Whether all the proposal does is to change the script. The script is not asked about this,
/// since a broken script could then never be replaced.
fn only_changes_script(kind: &ProposalKind) -> bool {
    match kind {
        ProposalKind::FunctionCall {
            receiver_id,
            actions,
        } => {
            *receiver_id == env::current_account_id()
                && !actions.is_empty()
                && actions.iter().all(|action| {
                    ["set_policy_script", "remove_policy_script"]
                        .contains(&action.method_name.as_str())
                })
        }
        _ => false,
    }
}

/// Whether the proposal could be a way around the script, by changing the code of the contract,
/// who can vote, or the script. No wildcard, so that new kinds have to be considered.
fn changes_rules(kind: &ProposalKind) -> bool {
    match kind {
        ProposalKind::ChangePolicy { .. }
        | ProposalKind::AddMemberToRole { .. }
        | ProposalKind::RemoveMemberFromRole { .. }
        | ProposalKind::UpgradeSelf { .. }
        | ProposalKind::SetStakingContract { .. }
        | ProposalKind::FactoryInfoUpdate { .. }
        | ProposalKind::ChangePolicyAddOrUpdateRole { .. }
        | ProposalKind::ChangePolicyRemoveRole { .. }
        | ProposalKind::ChangePolicyUpdateDefaultVotePolicy { .. }
        | ProposalKind::ChangePolicyUpdateParameters { .. } => true,
        // The contract can call its own private methods
        ProposalKind::FunctionCall { receiver_id, .. }
        | ProposalKind::UpgradeRemote { receiver_id, .. } => {
            *receiver_id == env::current_account_id()
        }
        ProposalKind::ChangeConfig { .. }
        | ProposalKind::Transfer { .. }
        | ProposalKind::AddBounty { .. }
        | ProposalKind::BountyDone { .. }
        | ProposalKind::Vote => false,
    }
}

fn has_vote(proposal: &Proposal, account_id: &AccountId, reject: bool) -> bool {
    match proposal.votes.get(account_id) {
        Some(Vote::Approve) => !reject,
        Some(Vote::Reject) => reject,
        _ => false,
    }
}

/// Status of a proposal that the votes approved at `passed`.
fn status_after_votes(
    proposal: &Proposal,
    requirements: &Requirements,
    minimum_delay_seconds: u64,
    passed: u64,
    proposal_period: u64,
    now: u64,
) -> ProposalStatus {
    if requirements.reject {
        return ProposalStatus::Rejected;
    }
    let delay = requirements
        .delay_seconds
        .max(minimum_delay_seconds)
        .saturating_mul(NS);
    let ready = passed.saturating_add(delay);
    if now > ready.saturating_add(proposal_period) {
        ProposalStatus::Expired
    } else if now < ready
        || !requirements
            .approvals
            .iter()
            .all(|account_id| has_vote(proposal, account_id, false))
    {
        ProposalStatus::InProgress
    } else {
        ProposalStatus::Approved
    }
}

#[cfg(target_arch = "wasm32")]
fn run_script(script: &str, function_name: &str, input: &str) -> Result<String, String> {
    use quickjs_rust_near::jslib::{call_pure_function, compile_pure_function};
    let bytecode = compile_pure_function(script.to_string(), function_name);
    call_pure_function(&bytecode, input)
}

/// QuickJS is only part of the contract, not of the build that generates the ABI.
#[cfg(not(target_arch = "wasm32"))]
fn run_script(_script: &str, _function_name: &str, _input: &str) -> Result<String, String> {
    Err("Scripts only run in the contract".to_string())
}

fn parse_answer(answer: &str) -> Result<Requirements, String> {
    let requirements: Requirements =
        near_sdk::serde_json::from_str(answer).map_err(|error| error.to_string())?;
    if requirements.delay_seconds > MAX_DELAY_SECONDS {
        return Err(format!("delay_seconds is more than {MAX_DELAY_SECONDS}"));
    }
    Ok(requirements)
}

/// Ask the script. Anything but a clear answer fails the transaction, so that nothing is
/// approved by mistake.
fn ask_script(script: &str, proposal_id: u64, proposal: &Proposal) -> Requirements {
    let input = near_sdk::serde_json::json!({
        "id": proposal_id,
        "proposer": proposal.proposer,
        "description": proposal.description,
        "kind": proposal.kind,
        "votes": proposal.votes,
        "submitted_at": proposal.submission_time.0 / NS,
        "now": env::block_timestamp() / NS,
    });
    let answer = run_script(script, "policy", &input.to_string())
        .unwrap_or_else(|error| env::panic_str(&format!("ERR_POLICY_SCRIPT: {error}")));
    parse_answer(&answer)
        .unwrap_or_else(|error| env::panic_str(&format!("ERR_POLICY_SCRIPT_ANSWER: {error}")))
}

impl Contract {
    /// The policy, or the number of delegated tokens, may have changed since the votes passed, so
    /// that they are not enough anymore. If the next vote makes them enough again, that is a new
    /// pass, with a new wait. This has to be called before that vote is counted, since they are
    /// enough after it.
    pub(crate) fn forget_lapsed_passed_time(
        &self,
        policy: &Policy,
        proposal: &Proposal,
        proposal_id: u64,
    ) {
        if env::storage_has_key(&passed_key(proposal_id)) {
            let all_roles = policy.roles.iter().map(|r| r.name.clone()).collect();
            let status = policy.vote_status(proposal, all_roles, self.total_delegation_amount);
            if status != ProposalStatus::Approved {
                forget_passed_time(proposal_id);
            }
        }
    }

    /// Status of the proposal by the votes, and then by the policy script if there is one.
    pub(crate) fn internal_proposal_status(
        &self,
        policy: &Policy,
        proposal: &Proposal,
        proposal_id: u64,
        roles: Vec<String>,
    ) -> ProposalStatus {
        let Some(script) = read_policy_script() else {
            return policy.proposal_status(proposal, roles, self.total_delegation_amount);
        };
        // Also checked by `proposal_status`, but that is not always called below. Without this, a
        // proposal that has been executed could be executed again.
        assert!(
            matches!(
                proposal.status,
                ProposalStatus::InProgress | ProposalStatus::Failed
            ),
            "ERR_PROPOSAL_NOT_IN_PROGRESS"
        );
        let changes_rules = changes_rules(&proposal.kind);
        if changes_rules
            && script
                .guardians
                .iter()
                .any(|guardian| has_vote(proposal, guardian, true))
        {
            return ProposalStatus::Rejected;
        }

        let now = env::block_timestamp();
        let passed = match env::storage_read(&passed_key(proposal_id)) {
            Some(passed) => {
                // The voting period does not apply while waiting. The policy may have changed
                // since the votes passed, so that they are not enough anymore.
                let all_roles = policy.roles.iter().map(|r| r.name.clone()).collect();
                let status = policy.vote_status(proposal, all_roles, self.total_delegation_amount);
                if status != ProposalStatus::Approved {
                    return if status == ProposalStatus::InProgress
                        || status == ProposalStatus::Failed
                    {
                        policy.proposal_status(proposal, vec![], self.total_delegation_amount)
                    } else {
                        status
                    };
                }
                u64::from_le_bytes(passed.try_into().expect("ERR_POLICY_SCRIPT_STATE"))
            }
            None => {
                let status = policy.proposal_status(proposal, roles, self.total_delegation_amount);
                if status != ProposalStatus::Approved {
                    return status;
                }
                env::storage_write(&passed_key(proposal_id), &now.to_le_bytes());
                now
            }
        };

        let requirements = if only_changes_script(&proposal.kind) {
            Requirements::default()
        } else {
            ask_script(&script.script, proposal_id, proposal)
        };
        status_after_votes(
            proposal,
            &requirements,
            if changes_rules {
                script.change_delay_seconds
            } else {
                0
            },
            passed,
            policy.proposal_period.0,
            now,
        )
    }
}

#[near]
impl Contract {
    /// Set or replace the policy script, with a proposal to call this method on the DAO itself.
    /// The delay and the guardians stay as they are if left out.
    #[private]
    pub fn set_policy_script(
        &mut self,
        script: String,
        change_delay_seconds: Option<u64>,
        guardians: Option<Vec<AccountId>>,
    ) {
        // Find mistakes now rather than when the next proposal is voted on
        let check = format!("{script}\n;function __check() {{ return typeof policy; }}");
        assert_eq!(
            run_script(&check, "__check", "{}"),
            Ok("\"function\"".to_string()),
            "ERR_NO_POLICY_FUNCTION"
        );
        let current = read_policy_script();
        let new = PolicyScript {
            script,
            change_delay_seconds: change_delay_seconds
                .or(current.as_ref().map(|c| c.change_delay_seconds))
                .unwrap_or(DEFAULT_CHANGE_DELAY_SECONDS),
            guardians: guardians
                .or(current.map(|c| c.guardians))
                .unwrap_or_default(),
        };
        assert!(
            new.change_delay_seconds <= MAX_DELAY_SECONDS,
            "ERR_CHANGE_DELAY_TOO_LONG"
        );
        let data = near_sdk::borsh::to_vec(&VersionedPolicyScript::V1(new)).unwrap();
        env::storage_write(SCRIPT_KEY, &data);
    }

    /// Go back to only the votes.
    #[private]
    pub fn remove_policy_script(&mut self) {
        env::storage_remove(SCRIPT_KEY);
    }

    pub fn get_policy_script(&self) -> Option<PolicyScript> {
        read_policy_script()
    }

    /// What the script requires for a proposal with the votes it has now. With `script`, what
    /// another script would require, to try it before proposing it.
    pub fn get_proposal_requirements(&self, id: u64, script: Option<String>) -> Requirements {
        let proposal: Proposal = self.proposals.get(&id).expect("ERR_NO_PROPOSAL").into();
        let script = script
            .or(read_policy_script().map(|s| s.script))
            .expect("ERR_NO_POLICY_SCRIPT");
        ask_script(&script, id, &proposal)
    }

    /// When the votes approved the proposal, which is what the delay counts from. Nothing if they
    /// have not, or if the proposal is finished: approved and executed, rejected, removed or expired.
    pub fn get_proposal_passed_time(&self, id: u64) -> Option<U64> {
        env::storage_read(&passed_key(id))
            .map(|data| U64(u64::from_le_bytes(data.try_into().unwrap())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use near_sdk::test_utils::{VMContextBuilder, accounts};
    use near_sdk::testing_env;
    use std::collections::HashMap;

    fn proposal(votes: &[(AccountId, Vote)]) -> Proposal {
        Proposal {
            proposer: accounts(0),
            description: String::new(),
            kind: ProposalKind::Vote,
            status: ProposalStatus::InProgress,
            vote_counts: HashMap::new(),
            votes: votes.iter().cloned().collect(),
            submission_time: U64(0),
            last_actions_log: VecDeque::new(),
        }
    }

    #[test]
    fn test_status_after_votes() {
        let requirements = Requirements {
            approvals: vec![accounts(1)],
            delay_seconds: 10,
            reject: false,
        };
        let status = |votes: &[(AccountId, Vote)], minimum: u64, now: u64| {
            status_after_votes(
                &proposal(votes),
                &requirements,
                minimum,
                100 * NS,
                50 * NS,
                now * NS,
            )
        };
        let approved = [(accounts(1), Vote::Approve)];
        assert_eq!(status(&approved, 0, 109), ProposalStatus::InProgress);
        assert_eq!(status(&approved, 0, 110), ProposalStatus::Approved);
        assert_eq!(status(&approved, 20, 110), ProposalStatus::InProgress);
        assert_eq!(status(&approved, 20, 120), ProposalStatus::Approved);
        assert_eq!(status(&approved, 0, 161), ProposalStatus::Expired);
        assert_eq!(status(&[], 0, 120), ProposalStatus::InProgress);
        let rejected = [(accounts(1), Vote::Reject)];
        assert_eq!(status(&rejected, 0, 120), ProposalStatus::InProgress);

        // A huge delay does not wrap around
        let forever = Requirements {
            approvals: vec![],
            delay_seconds: u64::MAX,
            reject: false,
        };
        let status = status_after_votes(&proposal(&[]), &forever, 0, NS, NS, 1000 * NS);
        assert_eq!(status, ProposalStatus::InProgress);

        // Rejecting comes before everything else, also while waiting and after expiry
        let reject = Requirements {
            approvals: vec![accounts(1)],
            delay_seconds: 10,
            reject: true,
        };
        for now in [100, 115, 1000] {
            let status = status_after_votes(
                &proposal(&approved),
                &reject,
                0,
                100 * NS,
                50 * NS,
                now * NS,
            );
            assert_eq!(status, ProposalStatus::Rejected);
        }
    }

    #[test]
    fn test_ways_around_the_script() {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(accounts(0))
                .build()
        );
        let call = |receiver: AccountId, methods: &[&str]| -> ProposalKind {
            let actions: Vec<_> = methods
                .iter()
                .map(|m| near_sdk::serde_json::json!({"method_name": m, "args": "", "deposit": "0", "gas": "1"}))
                .collect();
            near_sdk::serde_json::from_value(near_sdk::serde_json::json!(
                {"FunctionCall": {"receiver_id": receiver, "actions": actions}}
            ))
            .unwrap()
        };
        let set = call(accounts(0), &["set_policy_script"]);
        assert!(only_changes_script(&set) && changes_rules(&set));
        // The script is asked if anything else is done in the same proposal
        let more = call(accounts(0), &["set_policy_script", "migrate"]);
        assert!(!only_changes_script(&more) && changes_rules(&more));
        assert!(!only_changes_script(&call(accounts(0), &[])));
        let other = call(accounts(1), &["set_policy_script"]);
        assert!(!only_changes_script(&other) && !changes_rules(&other));
    }

    #[test]
    fn test_approved_upgrade() {
        let call = |caller: &str, seconds: u64| {
            testing_env!(
                VMContextBuilder::new()
                    .current_account_id("dao.factory.near".parse().unwrap())
                    .predecessor_account_id(caller.parse().unwrap())
                    .block_timestamp(seconds * NS)
                    .build()
            );
        };
        call("member.near", 100);
        assert_eq!(approved_upgrade(), None);
        approve_upgrade([1; 32]);
        assert_eq!(approved_upgrade(), None);
        call("factory.near", 101);
        assert_eq!(approved_upgrade(), Some([1; 32]));
        call("factory.near", 100 + 60 * 60 + 1);
        assert_eq!(approved_upgrade(), None);

        // Only the latest one, and only once
        approve_upgrade([2; 32]);
        assert_eq!(approved_upgrade(), Some([2; 32]));
        clear_approved_upgrade();
        assert_eq!(approved_upgrade(), None);
    }

    #[test]
    fn test_answer_must_be_clear() {
        let parse = |s: &str| parse_answer(s).is_ok();
        assert!(parse(r#"{"approvals":["a.near"],"delay_seconds":1}"#));
        assert!(parse(r#"{"approvals":[],"delay_seconds":315360000}"#));
        let reject = r#"{"approvals":[],"delay_seconds":0,"reject":true}"#;
        assert!(parse_answer(reject).unwrap().reject);
        for unclear in [
            "{}",
            "true",
            r#"{"approvals":[]}"#,
            r#"{"delay_seconds":1}"#,
            r#"{"approvals":[],"delay_seconds":-1}"#,
            r#"{"approvals":[],"delay_seconds":1.5}"#,
            r#"{"approvals":[],"delay_seconds":null}"#,
            r#"{"approvals":["Not An Account"],"delay_seconds":1}"#,
            r#"{"approvals":[],"delay_seconds":1,"delay_secs":9}"#,
            r#"{"approvals":[],"delay_seconds":315360001}"#,
            r#"{"approvals":[],"delay_seconds":0,"reject":"yes"}"#,
            r#"{"reject":true}"#,
        ] {
            assert!(!parse(unclear), "{unclear}");
        }
    }
}
