use crate::error::Error;

pub fn transport_failure(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    if std::error::Error::source(&error).is_some() {
        return Error::message(crate::error::chain_text(&error));
    }
    Error::foreign(error)
}
