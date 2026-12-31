use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Debug)]
pub enum Error {
    BadRequest(String),
    Unauthorized,
    Forbidden(&'static str),
    Conflict(String),
    TooManyRequests,
    /// The core does not answer.
    Unavailable(String),
    Internal(String),
}

impl Error {
    /// What the user should read.
    pub fn message(self) -> String {
        self.parts().1
    }

    fn parts(self) -> (StatusCode, String) {
        match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "sign in first".into()),
            Self::Forbidden(message) => (StatusCode::FORBIDDEN, message.into()),
            Self::Conflict(message) => (StatusCode::CONFLICT, message),
            Self::TooManyRequests => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed attempts; try again in a few minutes".into(),
            ),
            Self::Unavailable(message) => (StatusCode::BAD_GATEWAY, message),
            Self::Internal(message) => (StatusCode::INTERNAL_SERVER_ERROR, message),
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, message) = self.parts();
        (status, Json(json!({ "message": message }))).into_response()
    }
}
