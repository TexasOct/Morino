use agent_client_protocol::v1::schema as acp;
use octarium_domain::session::message::ContentBlock;

use super::StreamError;

pub(super) fn block(content: &acp::ContentBlock) -> Result<ContentBlock, StreamError> {
    Ok(match content {
        acp::ContentBlock::Text(text) => ContentBlock::Text(text.text.clone()),
        acp::ContentBlock::Image(image) => ContentBlock::Image {
            mime_type: Some(image.mime_type.clone()),
            data: Some(image.data.clone()),
        },
        acp::ContentBlock::Resource(resource) => match &resource.resource {
            acp::EmbeddedResourceResource::TextResourceContents(text) => {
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
