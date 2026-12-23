use agent_client_protocol::v1::schema::{self, EmbeddedResourceResource};
use octarium_domain::session::message::ContentBlock;

use super::StreamError;

pub(super) fn block(content: &schema::ContentBlock) -> Result<ContentBlock, StreamError> {
    Ok(match content {
        schema::ContentBlock::Text(text) => ContentBlock::Text(text.text.clone()),
        schema::ContentBlock::Image(image) => ContentBlock::Image {
            mime_type: Some(image.mime_type.clone()),
            data: Some(image.data.clone()),
        },
        schema::ContentBlock::Resource(resource) => match &resource.resource {
            EmbeddedResourceResource::TextResourceContents(text) => {
                ContentBlock::Text(text.text.clone())
            }
            _ => ContentBlock::Unknown(
                serde_json::to_value(content)
                    .map_err(|_| StreamError::InvalidContent)?
                    .into(),
            ),
        },
        _ => ContentBlock::Unknown(
            serde_json::to_value(content)
                .map_err(|_| StreamError::InvalidContent)?
                .into(),
        ),
    })
}
