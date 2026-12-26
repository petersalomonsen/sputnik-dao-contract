//! Run with `cargo test --workspace --features sputnikdao2/policy-script`
#![cfg(feature = "policy-script")]

use near_api::{AccountId, Contract, NearToken, Signer};
use near_sandbox::config::{DEFAULT_GENESIS_ACCOUNT, DEFAULT_GENESIS_ACCOUNT_PRIVATE_KEY};
use near_sdk::base64::{Engine as _, engine::general_purpose::STANDARD};
use near_sdk::json_types::U128;
use near_sdk::serde_json::{Value, json};
use sputnikdao2::{ProposalInput, ProposalKind, VersionedPolicy};
use std::time::Duration;
use testresult::TestResult;

mod utils;
use crate::utils::*;

const DELAY_SECONDS: u64 = 12;

/// Small transfers need the key and the identity. Large ones also have to wait.
const SCRIPT: &str = "
function policy(proposal) {
    const approvals = ['key.sandbox', 'identity.sandbox'];
    const transfer = proposal.kind.Transfer;
    const small = transfer && transfer.token_id === '' && BigInt(transfer.amount) <= 10n * 10n ** 24n;
    return { approvals, delay_seconds: small ? 0 : 12 };
}";

struct Dao {
    ctx: TestContext,
    contract: Contract,
    proposer: AccountId,
}

fn account(name: &str) -> AccountId {
    format!("{name}.sandbox").parse().unwrap()
}

impl Dao {
    /// A DAO where two of the three members can approve
    async fn new() -> testresult::TestResult<Self> {
        let sandbox = near_sandbox::Sandbox::start_sandbox_with_version("2.15.3").await?;
        let members = ["key", "identity", "recovery"].map(account);
        for member in members.iter().chain([&account("shop")]) {
            sandbox
                .create_account(member.clone())
                .initial_balance(NearToken::from_near(10))
                .send()
                .await?;
        }
        let signer = Signer::from_secret_key(DEFAULT_GENESIS_ACCOUNT_PRIVATE_KEY.parse()?)?;
        let (ctx, contract) = setup_dao_with_params(
            DEFAULT_GENESIS_ACCOUNT.to_owned(),
            signer,
            sandbox,
            VersionedPolicy::Default(members.iter().map(to_sdk).collect()),
        )
        .await?;
        let proposer = contract.0.clone();
        Ok(Self {
            ctx,
            contract,
            proposer,
        })
    }

    /// The same DAO, but created by a factory, which is needed for upgrades with proposals
    async fn from_factory() -> testresult::TestResult<(Self, Contract)> {
        let (ctx, factory) = setup_factory().await?;
        let members = ["key", "identity", "recovery"].map(account);
        for member in &members {
            ctx.sandbox
                .create_account(member.clone())
                .initial_balance(NearToken::from_near(20))
                .send()
                .await?;
            wait_for_account(&ctx.sandbox_network, member).await;
        }
        let args = json!({
            "config": {"name": "test", "purpose": "to test", "metadata": ""},
            "policy": members,
        });
        factory
            .call_function(
                "create",
                json!({"name": "dao", "args": STANDARD.encode(args.to_string())}),
            )
            .transaction()
            .deposit(NearToken::from_near(10))
            .max_gas()
            .with_signer(ctx.root.clone(), ctx.signer.clone())
            .send_to(&ctx.sandbox_network)
            .await?
            .into_result()?;
        let dao = Self {
            contract: Contract(format!("dao.{}", factory.0).parse()?),
            proposer: account("key"),
            ctx,
        };
        Ok((dao, factory))
    }

    async fn call(&self, who: &AccountId, method: &str, args: Value) -> Result<u64, String> {
        let result = self
            .contract
            .call_function(method, args)
            .transaction()
            .max_gas()
            .with_signer(who.clone(), self.ctx.signer.clone())
            .send_to(&self.ctx.sandbox_network)
            .await
            .map_err(|e| format!("{e:?}"))?;
        let gas = result.receipt_outcomes()[0].gas_burnt.as_gas();
        result.into_result().map_err(|e| format!("{e:?}"))?;
        Ok(gas)
    }

    async fn view<T: near_sdk::serde::de::DeserializeOwned + Send + Sync>(
        &self,
        method: &str,
        args: Value,
    ) -> testresult::TestResult<T> {
        Ok(self
            .contract
            .call_function(method, args)
            .read_only()
            .fetch_from(&self.ctx.sandbox_network)
            .await?
            .data)
    }

    async fn propose(&self, kind: Value) -> testresult::TestResult<u64> {
        let kind: ProposalKind = near_sdk::serde_json::from_value(kind)?;
        let proposal = ProposalInput {
            description: "test".to_string(),
            kind,
        };
        Ok(
            add_proposal_as(&self.ctx, &self.contract, &self.proposer, proposal)
                .await
                .json()?,
        )
    }

    async fn act(&self, who: &str, id: u64, action: &str) -> Result<u64, String> {
        let kind = get_proposal_kind(&self.ctx, &self.contract, id)
            .await
            .map_err(|_| "no proposal".to_string())?;
        let args = json!({"id": id, "action": action, "proposal": kind});
        self.call(&account(who), "act_proposal", args).await
    }

    async fn approve(&self, who: &[&str], id: u64) -> Result<u64, String> {
        let mut gas = 0;
        for who in who {
            gas = self.act(who, id, "VoteApprove").await?;
        }
        Ok(gas)
    }

    async fn status(&self, id: u64) -> testresult::TestResult<String> {
        let proposal: Value = self.view("get_proposal", json!({"id": id})).await?;
        Ok(proposal["status"].as_str().unwrap().to_string())
    }

    fn transfer(near: u128) -> Value {
        json!({"Transfer": {
            "token_id": "", "receiver_id": "shop.sandbox",
            "amount": U128(NearToken::from_near(near).as_yoctonear())
        }})
    }

    fn call_self(&self, method: &str, args: Value) -> Value {
        json!({"FunctionCall": {"receiver_id": self.contract.0, "actions": [{
            "method_name": method, "args": STANDARD.encode(args.to_string()),
            "deposit": "0", "gas": "100000000000000"
        }]}})
    }

    async fn set_first_script(&self, script: &str, guardians: Value) -> TestResult {
        let args = json!({"script": script, "change_delay_seconds": DELAY_SECONDS, "guardians": guardians});
        let id = self
            .propose(self.call_self("set_policy_script", args))
            .await?;
        self.approve(&["key", "identity"], id).await?;
        assert_eq!(self.status(id).await?, "Approved");
        Ok(())
    }

    /// Replace the contract, with the key of the account
    async fn deploy(&self, code: &[u8]) -> TestResult {
        Contract::deploy(self.contract.0.clone())
            .use_code(code.to_vec())
            .with_init_call("migrate", json!({}))?
            .max_gas()
            .with_signer(self.ctx.signer.clone())
            .send_to(&self.ctx.sandbox_network)
            .await?
            .into_result()?;
        Ok(())
    }

    async fn shop_balance(&self) -> testresult::TestResult<u128> {
        Ok(near_api::Tokens::account(account("shop"))
            .near_balance()
            .fetch_from(&self.ctx.sandbox_network)
            .await?
            .total
            .as_near())
    }
}

async fn wait() {
    tokio::time::sleep(Duration::from_secs(DELAY_SECONDS + 3)).await;
}

fn assert_error<T: std::fmt::Debug>(result: Result<T, String>, expected: &str) {
    let error = result.unwrap_err();
    assert!(error.contains(expected), "{error}");
}

#[tokio::test]
async fn test_small_and_large_transfers() -> TestResult {
    let dao = Dao::new().await?;
    let without = dao.propose(Dao::transfer(1)).await?;
    let gas_without = dao.approve(&["key", "identity"], without).await?;
    dao.set_first_script(SCRIPT, json!([])).await?;

    // Enough votes, but not from the accounts that the script requires
    let small = dao.propose(Dao::transfer(5)).await?;
    dao.approve(&["key", "recovery"], small).await?;
    assert_eq!(dao.status(small).await?, "InProgress");
    assert_eq!(dao.shop_balance().await?, 11);
    let gas_with = dao.approve(&["identity"], small).await?;
    assert_eq!(dao.status(small).await?, "Approved");
    assert_eq!(dao.shop_balance().await?, 16);
    println!(
        "deciding vote: {:.2} Tgas without script, {:.2} Tgas with",
        gas_without as f64 / 1e12,
        gas_with as f64 / 1e12
    );

    // One vote is never enough, whatever the script says
    let one = dao.propose(Dao::transfer(5)).await?;
    dao.approve(&["key"], one).await?;
    assert_error(dao.act("key", one, "Finalize").await, "ERR_PROPOSAL_NOT");

    let large = dao.propose(Dao::transfer(50)).await?;
    dao.approve(&["key", "identity"], large).await?;
    assert_eq!(dao.status(large).await?, "InProgress");
    assert_error(dao.act("key", large, "Finalize").await, "ERR_PROPOSAL_NOT");
    let requirements: Value = dao
        .view("get_proposal_requirements", json!({"id": large}))
        .await?;
    assert_eq!(requirements["delay_seconds"], DELAY_SECONDS);
    wait().await;
    dao.act("key", large, "Finalize").await?;
    assert_eq!(dao.status(large).await?, "Approved");
    assert_eq!(dao.shop_balance().await?, 66);
    Ok(())
}

#[tokio::test]
async fn test_broken_script_can_be_replaced() -> TestResult {
    let dao = Dao::new().await?;
    // Scripts that can not work are not accepted
    for script in ["function policy( {", "const a = 1;"] {
        let args = json!({"script": script});
        let id = dao
            .propose(dao.call_self("set_policy_script", args))
            .await?;
        let _ = dao.approve(&["key", "identity"], id).await;
        assert_eq!(dao.status(id).await?, "Failed");
    }
    let script: Value = dao.view("get_policy_script", json!({})).await?;
    assert!(script.is_null());

    let broken = "function policy(p) {
        if (p.kind.Transfer) throw new Error('oops');
        return { approvals: [] };
    }";
    dao.set_first_script(broken, json!([])).await?;
    let transfer = dao.propose(Dao::transfer(5)).await?;
    let vote = dao.propose(json!("Vote")).await?;
    dao.approve(&["key"], transfer).await?;
    dao.approve(&["key"], vote).await?;
    assert_error(dao.approve(&["identity"], transfer).await, "oops");
    assert_error(
        dao.approve(&["identity"], vote).await,
        "ERR_POLICY_SCRIPT_ANSWER",
    );
    assert_eq!(dao.shop_balance().await?, 10);
    // Rejecting does not need the script
    dao.act("identity", vote, "VoteReject").await?;
    dao.act("recovery", vote, "VoteReject").await?;
    assert_eq!(dao.status(vote).await?, "Rejected");

    let args = json!({"script": SCRIPT});
    let fix = dao
        .propose(dao.call_self("set_policy_script", args))
        .await?;
    dao.approve(&["key", "recovery"], fix).await?;
    assert_eq!(dao.status(fix).await?, "InProgress");
    wait().await;
    dao.act("key", fix, "Finalize").await?;
    assert_eq!(dao.status(fix).await?, "Approved");
    let script: Value = dao.view("get_policy_script", json!({})).await?;
    assert_eq!(script["script"], SCRIPT);
    assert_eq!(script["change_delay_seconds"], DELAY_SECONDS);
    // The vote that failed was not recorded, so it can be given again
    dao.approve(&["identity"], transfer).await?;
    assert_eq!(dao.shop_balance().await?, 15);
    Ok(())
}

#[tokio::test]
async fn test_no_way_around_the_wait() -> TestResult {
    let dao = Dao::new().await?;
    let relaxed = "function policy() { return { approvals: [], delay_seconds: 0 }; }";
    dao.set_first_script(relaxed, json!(["identity.sandbox"]))
        .await?;

    // Only the DAO itself can call these
    for method in ["set_policy_script", "remove_policy_script"] {
        let args = json!({"script": relaxed});
        assert_error(dao.call(&account("key"), method, args).await, "private");
    }

    // The script asks for no delay, but these could change the rules
    let shorter = json!({"script": relaxed, "change_delay_seconds": 0});
    let member = json!({"member_id": "shop.sandbox", "role": "council"});
    let policy: Value = dao.view("get_policy", json!({})).await?;
    let kinds = [
        dao.call_self("remove_policy_script", json!({})),
        dao.call_self("set_policy_script", shorter),
        dao.call_self("migrate", json!({})),
        json!({"AddMemberToRole": member}),
        json!({"ChangePolicy": {"policy": policy}}),
        json!({"UpgradeSelf": {"hash": "11111111111111111111111111111111"}}),
        json!({"FactoryInfoUpdate": {"factory_info": {"factory_id": "shop.sandbox", "auto_update": true}}}),
    ];
    let mut ids = vec![];
    for kind in kinds {
        let id = dao.propose(kind).await?;
        dao.approve(&["key", "recovery"], id).await?;
        assert_eq!(dao.status(id).await?, "InProgress", "{id}");
        assert_error(dao.act("key", id, "Finalize").await, "ERR_PROPOSAL_NOT");
        ids.push(id);
    }

    // The guardian stops the first one while it waits
    dao.act("identity", ids[0], "VoteReject").await?;
    assert_eq!(dao.status(ids[0]).await?, "Rejected");
    assert_error(dao.act("identity", ids[0], "VoteApprove").await, "ERR_");
    wait().await;
    let script: Value = dao.view("get_policy_script", json!({})).await?;
    assert_eq!(script["script"], relaxed);

    // The factory can not upgrade the contract without votes. First make "shop" the factory.
    dao.act("key", ids[6], "Finalize").await?;
    assert_error(
        dao.call(&account("shop"), "update", json!({})).await,
        "ERR_NO_AUTO_UPDATE_WITH_POLICY_SCRIPT",
    );

    // With a fourth member, the two votes for the proposals that still wait are not enough
    dao.act("key", ids[3], "Finalize").await?;
    assert_eq!(dao.status(ids[3]).await?, "Approved");
    assert_error(dao.act("key", ids[1], "Finalize").await, "ERR_PROPOSAL_NOT");
    Ok(())
}

/// Set `OTHER_DAO_WASM` to a build with another version of QuickJS
#[tokio::test]
async fn test_upgrade_keeps_script() -> TestResult {
    let dao = Dao::new().await?;
    dao.set_first_script(SCRIPT, json!([])).await?;
    let before = dao.propose(Dao::transfer(5)).await?;
    dao.approve(&["key"], before).await?;

    let other = match std::env::var("OTHER_DAO_WASM") {
        Ok(path) => std::fs::read(path)?,
        Err(_) => dao_wasm_bytes().to_vec(),
    };
    for code in [other, dao_wasm_bytes().to_vec()] {
        dao.deploy(&code).await?;
        let script: Value = dao.view("get_policy_script", json!({})).await?;
        assert_eq!(script["script"], SCRIPT);

        let small = dao.propose(Dao::transfer(1)).await?;
        dao.approve(&["key", "recovery"], small).await?;
        assert_eq!(dao.status(small).await?, "InProgress");
        dao.approve(&["identity"], small).await?;
        assert_eq!(dao.status(small).await?, "Approved");
    }
    // A vote from before the upgrades still counts
    dao.approve(&["identity"], before).await?;
    assert_eq!(dao.status(before).await?, "Approved");
    assert_eq!(dao.shop_balance().await?, 17);
    Ok(())
}

/// The votes weigh as many tokens as each account has delegated, instead of one each
#[tokio::test]
async fn test_votes_weighted_by_tokens() -> TestResult {
    let dao = Dao::new().await?;
    // The DAO only looks at which account calls it, so this does not have to be a contract
    let staking = Contract(create_named_account(&dao.ctx, "staking", 10).await?);
    let id = dao
        .propose(json!({"SetStakingContract": {"staking_id": staking.0}}))
        .await?;
    dao.approve(&["key", "identity"], id).await?;
    for (who, tokens) in [("key", 10), ("identity", 30), ("recovery", 60)] {
        register_and_delegate(&dao.ctx, &dao.contract, &staking, &account(who), tokens).await?;
    }
    let mut policy: Value = dao.view("get_policy", json!({})).await?;
    policy["roles"][1]["name"] = json!("holders");
    policy["roles"][1]["kind"] = json!({"Member": "1"});
    policy["default_vote_policy"] =
        json!({"weight_kind": "TokenWeight", "quorum": "0", "threshold": [1, 2]});
    let id = dao
        .propose(json!({"ChangePolicy": {"policy": policy}}))
        .await?;
    dao.approve(&["key", "identity"], id).await?;
    assert_eq!(dao.status(id).await?, "Approved");
    // 70 of 100 tokens
    let args = json!({"script": SCRIPT, "change_delay_seconds": DELAY_SECONDS});
    let id = dao
        .propose(dao.call_self("set_policy_script", args))
        .await?;
    dao.approve(&["key", "recovery"], id).await?;
    assert_eq!(dao.status(id).await?, "Approved");

    // Most of the tokens are not enough without the accounts that the script requires
    let small = dao.propose(Dao::transfer(5)).await?;
    dao.approve(&["recovery"], small).await?;
    assert_eq!(dao.status(small).await?, "InProgress");
    assert_eq!(dao.shop_balance().await?, 10);
    dao.approve(&["key", "identity"], small).await?;
    assert_eq!(dao.status(small).await?, "Approved");
    assert_eq!(dao.shop_balance().await?, 15);

    // Those accounts are not enough without most of the tokens. The wait starts when they are.
    let large = dao.propose(Dao::transfer(50)).await?;
    dao.approve(&["key", "identity"], large).await?;
    let passed = || dao.view::<Value>("get_proposal_passed_time", json!({"id": large}));
    assert!(passed().await?.is_null());
    dao.approve(&["recovery"], large).await?;
    assert!(passed().await?.is_string());
    assert_eq!(dao.status(large).await?, "InProgress");

    // More tokens are delegated during the wait, so that the 100 are no longer most of them
    register_and_delegate(&dao.ctx, &dao.contract, &staking, &staking.0, 200).await?;
    wait().await;
    assert_error(dao.act("key", large, "Finalize").await, "ERR_PROPOSAL_NOT");
    assert_eq!(dao.shop_balance().await?, 15);
    dao.approve(&["staking"], large).await?;
    assert_eq!(dao.status(large).await?, "Approved");
    assert_eq!(dao.shop_balance().await?, 65);
    Ok(())
}

/// Without policy scripts in the contract, only the votes count. The script is still stored, and
/// applies again if the contract gets policy scripts back.
#[tokio::test]
async fn test_upgrade_to_contract_without_scripts() -> TestResult {
    let dao = Dao::new().await?;
    dao.set_first_script(SCRIPT, json!([])).await?;
    // The script holds these back, since the identity has not approved them
    let small = dao.propose(Dao::transfer(5)).await?;
    dao.approve(&["key", "recovery"], small).await?;
    assert_eq!(dao.status(small).await?, "InProgress");
    let one_vote = dao.propose(Dao::transfer(5)).await?;
    dao.approve(&["key"], one_vote).await?;

    dao.deploy(dao_without_scripts_wasm_bytes()).await?;
    let script = dao
        .call(&account("key"), "get_policy_script", json!({}))
        .await;
    assert_error(script, "MethodNotFound");

    // The DAO and its votes are still there, and two votes are now enough, but not one
    assert_eq!(dao.shop_balance().await?, 10);
    dao.act("key", small, "Finalize").await?;
    assert_eq!(dao.status(small).await?, "Approved");
    assert_eq!(dao.shop_balance().await?, 15);
    assert_error(
        dao.act("key", one_vote, "Finalize").await,
        "ERR_PROPOSAL_NOT",
    );
    let large = dao.propose(Dao::transfer(50)).await?;
    dao.approve(&["key", "recovery"], large).await?;
    assert_eq!(dao.status(large).await?, "Approved");
    assert_eq!(dao.shop_balance().await?, 65);

    dao.deploy(dao_wasm_bytes()).await?;
    let script: Value = dao.view("get_policy_script", json!({})).await?;
    assert_eq!(script["script"], SCRIPT);
    dao.approve(&["recovery"], one_vote).await?;
    assert_eq!(dao.status(one_vote).await?, "InProgress");
    dao.approve(&["identity"], one_vote).await?;
    assert_eq!(dao.status(one_vote).await?, "Approved");
    assert_eq!(dao.shop_balance().await?, 70);
    Ok(())
}

#[tokio::test]
async fn test_upgrade_with_proposal() -> TestResult {
    let (dao, factory) = Dao::from_factory().await?;
    dao.set_first_script(SCRIPT, json!([])).await?;
    let hash: Value = factory
        .call_function_raw("store", dao_without_scripts_wasm_bytes().to_vec())
        .transaction()
        .max_gas()
        .deposit(NearToken::from_near(50))
        .with_signer(factory.0.clone(), dao.ctx.signer.clone())
        .send_to(&dao.ctx.sandbox_network)
        .await?
        .json()?;
    let update_from_factory = || async {
        factory
            .call_function(
                "update",
                json!({"account_id": dao.contract.0, "code_hash": hash}),
            )
            .transaction()
            .max_gas()
            .with_signer(factory.0.clone(), dao.ctx.signer.clone())
            .send_to(&dao.ctx.sandbox_network)
            .await
            .map_err(|e| format!("{e:?}"))?
            .into_result()
            .map_err(|e| format!("{e:?}"))
    };
    let refused = "ERR_NO_AUTO_UPDATE_WITH_POLICY_SCRIPT";
    assert_error(update_from_factory().await, refused);

    // The DAO can upgrade also when it does not want updates that it has not asked for
    let info = json!({"factory_id": factory.0, "auto_update": false});
    let no_auto_update = dao
        .propose(json!({"FactoryInfoUpdate": {"factory_info": info}}))
        .await?;
    let upgrade = dao.propose(json!({"UpgradeSelf": {"hash": hash}})).await?;
    for id in [no_auto_update, upgrade] {
        dao.approve(&["key", "identity"], id).await?;
        assert_eq!(dao.status(id).await?, "InProgress");
    }
    // Enough votes, but it still has to wait
    assert_error(update_from_factory().await, refused);
    assert_error(
        dao.act("key", upgrade, "Finalize").await,
        "ERR_PROPOSAL_NOT",
    );
    wait().await;
    dao.act("key", no_auto_update, "Finalize").await?;
    assert_error(update_from_factory().await, "ERR_MUST_BE_SELF_OR_FACTORY");
    let script: Value = dao.view("get_policy_script", json!({})).await?;
    assert_eq!(script["script"], SCRIPT);

    dao.act("key", upgrade, "Finalize").await?;
    assert_eq!(dao.status(upgrade).await?, "Approved");
    let script = dao
        .call(&account("key"), "get_policy_script", json!({}))
        .await;
    assert_error(script, "MethodNotFound");
    // It did not become a new proposal, as an update that the DAO has not asked for would
    let last: u64 = dao.view("get_last_proposal_id", json!({})).await?;
    assert_eq!(last, upgrade + 1);
    Ok(())
}
