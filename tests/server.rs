//! Serves the fake ArcGIS server of tests/fake.rs to the browser tests: prints its port and serves until stdin is
//! closed. The page of the tests has another origin. The server allows any, but answers no preflight, because the
//! requests of the extension need none.

mod fake;

use std::io::{BufRead, BufReader, Read, Write, stdin};
use std::net::{TcpListener, TcpStream};
use std::thread;

fn serve(mut connection: TcpStream) -> std::io::Result<()> {
    let mut lines = BufReader::new(connection.try_clone()?).lines();
    let request = lines.next().transpose()?.unwrap_or_default();
    // The requests have no body
    while lines.next().transpose()?.is_some_and(|line| !line.is_empty()) {}
    let mut parts = request.split(' ');
    let (method, path) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let (status, body) = match method {
        "GET" => ("200 OK", fake::respond(path).to_string()),
        _ => ("405 Method Not Allowed", String::new()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    connection.write_all(head.as_bytes())?;
    connection.write_all(body.as_bytes())
}

fn main() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    println!("{}", listener.local_addr().unwrap().port());
    thread::spawn(move || {
        for connection in listener.incoming().flatten() {
            thread::spawn(move || {
                if let Err(error) = serve(connection) {
                    eprintln!("a connection failed: {error}");
                }
            });
        }
    });
    let _ = stdin().read_to_end(&mut vec![]);
}
