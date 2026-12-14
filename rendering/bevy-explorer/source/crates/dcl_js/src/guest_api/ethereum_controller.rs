use super::prelude::*;
use crate::ethereum_controller;

pub const METHODS: &[&str] = &[
    "RequirePayment",
    "SignMessage",
    "ConvertMessageToObject",
    "SendAsync",
    "GetUserAccount",
];
pub const SYNC: &[&str] = &[
    "RequirePayment",
    "SignMessage",
    "ConvertMessageToObject",
    "GetUserAccount",
];

/// What a scene may ask of the provider; the op narrows it further.
const ALLOWED_METHODS: &[&str] = &[
    "eth_sendTransaction",
    "eth_getTransactionReceipt",
    "eth_estimateGas",
    "eth_call",
    "eth_getBalance",
    "eth_getStorageAt",
    "eth_blockNumber",
    "eth_gasPrice",
    "eth_protocolVersion",
    "net_version",
    "web3_sha3",
    "web3_clientVersion",
    "eth_getTransactionCount",
    "eth_getBlockByNumber",
    "eth_requestAccounts",
    "eth_signTypedData_v4",
    "eth_getCode",
];

const DEPRECATED: &str = "is not implemented, this method is deprecated in SDK7 APIs, please use \
                          sendAsync instead, you can use a library like ethers.js.";

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "SendAsync" => {
            let request = decode::<proto::SendAsyncRequest>(request)?;
            if !ALLOWED_METHODS.contains(&request.method.as_str()) {
                return Err(format!(
                    "The Ethereum method \"{}\" is not allowed on Decentraland Provider",
                    request.method
                ));
            }
            let result =
                ethereum_controller::op_send_async(state, request.method, request.json_params)
                    .await
                    .map_err(text)?;
            // the scene's provider expects a JSON-RPC response
            let response = serde_json::json!({
                "id": request.id,
                "jsonrpc": "2.0",
                "result": result,
            });
            Ok(proto::SendAsyncResponse {
                json_any_response: response.to_string(),
            }
            .encode_to_vec())
        }
        "RequirePayment" => Err(format!("`requirePayment {DEPRECATED}")),
        "SignMessage" => Err(format!("signMessage {DEPRECATED}")),
        "ConvertMessageToObject" => Err(format!("convertMessageToObject {DEPRECATED}")),
        "GetUserAccount" => Err(format!("getUserAccount {DEPRECATED}")),
        _ => unreachable!("a method in METHODS and not here"),
    }
}
