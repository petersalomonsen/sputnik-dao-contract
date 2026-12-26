use near_api::AccountId;

/// The sandbox answers before a new account is in a final block, which is where near-api looks up
/// the nonce of a transaction. Without waiting, using the account right away can fail.
pub async fn wait_for_account(network: &near_api::NetworkConfig, account_id: &AccountId) {
    for _ in 0..100 {
        if near_api::Account(account_id.clone())
            .view()
            .at(near_api::types::Reference::Final)
            .fetch_from(network)
            .await
            .is_ok()
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("{account_id} was not created in time");
}
