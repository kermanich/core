//! Everything that the test of build 4 needs, in one program: the shop that runs in copies, a registry
//! that holds only its image, load on each machine, and the driver on the Mac that breaks machines.
mod drive;
mod inside;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a[..] {
        ["serve"] => inside::serve().await,
        ["image"] => println!("{}", inside::Image::own().reference()),
        ["registry"] => inside::registry(inside::Image::own(), None).await,
        // Another program as `/shop`, for the tests of other builds.
        ["image", file] => println!("{}", inside::Image::of(file.as_ref()).reference()),
        ["registry", file] => inside::registry(inside::Image::of(file.as_ref()), None).await,
        // The password lies in a file, so that it is in no command line.
        ["registry", file, "private", password] => {
            let p = std::fs::read_to_string(password).expect("the file with the password");
            inside::registry(inside::Image::of(file.as_ref()), Some(p)).await;
        }
        ["ask", to] => match inside::get(to, "/ready").await {
            Ok(_) => println!("reached"),
            Err(e) => {
                println!("{e}");
                std::process::exit(1)
            }
        },
        // `kerm-e2e fetch 10.0.0.1:8080 /value`, and with a third word it writes.
        ["fetch", to, path, ref put @ ..] => {
            match inside::ask(to, "copy", path, put.first().copied()).await {
                Ok(t) => print!("{t}"),
                Err(e) => {
                    println!("NO ANSWER {e}");
                    std::process::exit(1)
                }
            }
        }
        ["load", to] => inside::load(to).await,
        ["drive", ref what @ ..] => std::process::exit(drive::run(what).await),
        _ => {
            eprintln!("kerm-e2e serve | image | registry | load <address:port> | drive <phase>...");
            std::process::exit(2);
        }
    }
}
