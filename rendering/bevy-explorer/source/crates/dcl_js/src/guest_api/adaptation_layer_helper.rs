use super::prelude::*;
use crate::adaption_layer_helper;

pub const METHODS: &[&str] = &["GetTextureSize"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "GetTextureSize" => {
            let src = decode::<proto::GetTextureSizeRequest>(request)?.src;
            let size = adaption_layer_helper::op_get_texture_size(state, src.clone())
                .await
                .map_err(text)?;
            Ok(proto::GetTextureSizeResponse {
                src,
                size: Some(proto::TextureSize {
                    width: size.width,
                    height: size.height,
                }),
            }
            .encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
