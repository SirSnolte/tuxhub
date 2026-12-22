/// A refused request; `field` names the setting it is about.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub message: String,
    pub field: Option<String>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            field: None,
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

/// A refused value of the setting `field`.
pub fn on_field(field: &str, message: impl Into<String>) -> Failure {
    Failure {
        message: message.into(),
        field: Some(field.to_string()),
    }
}
