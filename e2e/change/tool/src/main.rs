//! Requests of every kind that a service gets, and a program that answers them, to count what fails
//! while copies, proxies and machines come and go.
mod load;
mod serve;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a[..] {
        ["serve"] => serve::serve().await,
        // `kerm-flow load <address for the numbers> <kind>=<address>[/host]@<per second>...`
        ["load", numbers, ref what @ ..] if !what.is_empty() => load::load(numbers, what).await,
        _ => {
            eprintln!("kerm-flow serve | load <numbers> <new|keep|post|grpc|tcp|line>=<to>@<rate>...");
            std::process::exit(2);
        }
    }
}
