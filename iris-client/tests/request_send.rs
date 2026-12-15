#![recursion_limit = "64"]

#[cfg(test)]
mod tests {
    use iris_client::{Client, TextOptions};

    fn require_send<F: Future + Send>(_: impl FnOnce(&'static Client) -> F) {}

    #[test]
    fn request_futures_are_send_within_a_bounded_type_depth() {
        require_send(Client::get_rooms);
        require_send(|client| client.get_reply_status("request-1"));
        require_send(|client| async move {
            client
                .send_message("room", "message", &TextOptions::new())
                .await
        });
    }
}
