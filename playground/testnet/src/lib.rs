//! Serves the playground from a contract, with web4. The DAO contract is in here too, compressed, so
//! that nothing else is needed than this account.

use near_sdk::json_types::Base64VecU8;
use near_sdk::near;

#[near(serializers = [json])]
pub struct Web4Request {
    path: String,
}

#[near(serializers = [json])]
pub struct Web4Response {
    #[serde(rename = "contentType")]
    content_type: String,
    body: Base64VecU8,
}

#[near(contract_state)]
#[derive(Default)]
pub struct Playground {}

#[near]
impl Playground {
    pub fn web4_get(&self, request: Web4Request) -> Web4Response {
        let (content_type, body): (&str, &[u8]) = match request.path.as_str() {
            "/style.css" => ("text/css", include_bytes!("../../web/style.css")),
            "/near.js" => ("text/javascript", include_bytes!("../../web/near.js")),
            "/game.js" => ("text/javascript", include_bytes!("../../web/game.js")),
            "/app.js" => ("text/javascript", include_bytes!("../../web/app.js")),
            "/config.json" => ("application/json", include_bytes!("../config.json")),
            "/dao.wasm.gz" => (
                "application/octet-stream",
                include_bytes!("../dao.wasm.gz"),
            ),
            _ => (
                "text/html; charset=utf-8",
                include_bytes!("../../web/index.html"),
            ),
        };
        Web4Response {
            content_type: content_type.to_string(),
            body: body.to_vec().into(),
        }
    }
}
