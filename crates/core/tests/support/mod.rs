use nimblepost_core::{CancellationToken, PreparedRequest, execute};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

/// Send the prepared GET to loopback and return the request line exactly as received.
pub async fn received_request_line(listener: &TcpListener, request: PreparedRequest) -> String {
    let receive = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let mut header = String::new();
        loop {
            header.clear();
            assert!(reader.read_line(&mut header).await.unwrap() > 0);
            if header == "\r\n" {
                break;
            }
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        line
    };
    let cancel = CancellationToken::new();
    let (response, line) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(execute(request, &cancel), receive)
    })
    .await
    .expect("loopback request timed out");
    assert_eq!(response.unwrap().status, 200);
    line
}
