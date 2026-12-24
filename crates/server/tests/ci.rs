//! A job of CI from beginning to end with the real programs: a forge with TLS, a core, and the command line.
mod cores;
use cores::{Core, until};
use kermanich_github::provider::Provider;
use kermanich_proto::{
    ci::{Forge, Rule},
    cluster::{ClusterReply, ClusterRequest, Role},
};
use serde_json::{Value as Json, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, Mutex},
    time::SystemTime,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
};

/// The command line of this tree, built like the core of this test.
fn kermanich() -> PathBuf {
    let mut c = Command::new(env!("CARGO"));
    c.args(["build", "-q", "-p", "kermanich-cli", "--manifest-path"]);
    c.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml"));
    if !cfg!(debug_assertions) {
        c.arg("--release");
    }
    assert!(c.status().unwrap().success());
    Path::new(env!("CARGO_BIN_EXE_kermanich-core")).with_file_name("kermanich")
}
async fn answer(mut s: impl AsyncRead + AsyncWrite + Unpin, f: impl Fn(&str) -> (u16, Vec<u8>)) {
    let (mut head, mut b) = (vec![], [0]);
    while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).await.is_ok_and(|n| n == 1) {
        head.push(b[0]);
    }
    let (code, body) = f(&String::from_utf8_lossy(&head));
    let head = format!(
        "HTTP/1.1 {code} x\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(&[head.as_bytes(), &body].concat()).await;
    let _ = s.shutdown().await;
}
fn seconds() -> u64 {
    SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs()
}
fn both(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_signs_in_and_plans_over_the_network() {
    let mut c = Core::new("kci", 1);
    // The forge, with an authority that only this core knows.
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap().self_signed(&key).unwrap();
    let roots = c.dir.join("roots.pem");
    fs::write(&roots, cert.pem()).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("https://localhost:{}", l.local_addr().unwrap().port());
    let forge = Arc::new(Provider::new(&issuer, "", "", ""));
    let own = rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into());
    #[allow(deprecated)] // as in the core
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], own)
        .unwrap();
    let (tls, f) = (tokio_rustls::TlsAcceptor::from(Arc::new(tls)), forge.clone());
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let Ok(s) = tls.accept(s).await else { continue };
            answer(s, |head| {
                let a = f.answer(seconds(), head.split(' ').nth(1).unwrap_or("/"), "", "");
                (a.status, a.body)
            })
            .await;
        }
    });
    c.env.push(("SSL_CERT_FILE".into(), roots.display().to_string()));
    c.start();
    until("it leads", 20, async || c.members().await.iter().any(|m| m.leads)).await;
    let q = ClusterRequest::RaiseFormat { to: kermanich_proto::version::FORMAT };
    c.cluster(q).await.unwrap();
    let rule = Rule {
        name: "shop".into(),
        forge: Forge::GitLab,
        issuer: issuer.clone(),
        project: "acme/shop".into(),
        number: 4711,
        event: Some("merge_request_event".into()),
        branch: None,
        environment: None,
        protected: false,
        namespaces: vec!["/shop".into()],
        role: Role::Planner,
    };
    let program = kermanich();
    // What an owner does, with the command itself.
    let allow = Command::new(&program)
        .args(["--json", "ci", "allow", "shop", "--gitlab", &issuer, "--project", "acme/shop"])
        .args(["--number", "4711", "--event", "merge_request_event", "--namespace", "/shop"])
        .env("KERMANICH_RUN", c.dir.join("run"))
        .output()
        .unwrap();
    assert!(allow.status.success(), "{}", both(&allow));
    let j: Json = serde_json::from_slice(&allow.stdout).unwrap();
    let server = j["server"].as_str().unwrap().to_owned();
    let ClusterReply::CiRules { rules, .. } = c.cluster(ClusterRequest::CiRules).await.unwrap() else {
        panic!()
    };
    assert_eq!(rules[0].rule, rule);

    // The job, on a machine that knows nothing but what stands in its file.
    let target = c.dir.join("repo/targets/dev");
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(c.dir.join("repo/.git")).unwrap();
    let write = |namespace: &str| {
        let t = format!("target: 01k9x3m7q2v8r4t6w0y1z5abce\ninstallation: test\nnamespace: {namespace}\n");
        fs::write(target.join("target.yaml"), t).unwrap();
    };
    write("/shop");
    fs::write(target.join("a.yaml"), "kind: Secret\nname: a\nspec: {source: {import: {keys: [k]}}}\n")
        .unwrap();
    let run = |folder: &str, token: Option<&str>, more: &[(&str, &str)], args: &[&str]| {
        let folder = c.dir.join(folder);
        fs::create_dir_all(&folder).unwrap();
        let mut p = Command::new(&program);
        p.args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("KERMANICH_REMOTE", &folder);
        p.envs(token.map(|t| ("KERMANICH_ID_TOKEN", t))).envs(more.iter().copied());
        p.output().unwrap()
    };
    let token = |number: u64| {
        let s = forge.s.lock().unwrap();
        let now = seconds();
        let claims = json!({"iss": issuer, "aud": "kermanich:test", "sub": "x", "iat": now, "exp": now + 300,
            "jti": format!("j{number}{now}"), "project_id": number.to_string(), "source_project_id": number.to_string(),
            "pipeline_source": "merge_request_event", "ref": "new", "ref_type": "branch"});
        s.key.sign(&s.kid, &claims)
    };
    let login = ["ci", "login", "--server", &server, "--rule", "shop"];
    let good = token(4711);
    let o = run("job", Some(&good), &[], &login);
    assert!(o.status.success() && both(&o).contains("may work in /shop until"), "{}", both(&o));
    // Again, as after a lost answer.
    assert!(run("job", Some(&good), &[], &login).status.success());
    let folder = target.display().to_string();
    let plan = ["plan", &folder, "--format", "junit"];
    let o = run("job", None, &[], &plan);
    assert_eq!(o.status.code(), Some(2), "{}", both(&o));
    assert!(both(&o).contains("create Secret/a"), "{}", both(&o));
    // Nothing else, and nobody else.
    let refused = |o: Output, why: &str| {
        assert_eq!(o.status.code(), Some(1), "{}", both(&o));
        assert!(both(&o).contains(why), "{}", both(&o));
    };
    for args in [vec!["apply", &folder], vec!["status"], vec!["role", "list"], vec!["ci", "list"]] {
        refused(run("job", None, &[], &args), "this needs the role");
    }
    refused(run("thief", Some(&good), &[], &login), "used already");
    refused(run("other", Some(&token(99)), &[], &login), "no rule `shop` is for it");
    refused(run("nobody", None, &[], &login), "no job of GitHub Actions or GitLab CI");
    refused(run("fork", None, &[("GITHUB_ACTIONS", "true")], &login), "id-token: write");
    write("/bank");
    refused(run("job", None, &[], &["plan", &folder]), "`planner` or `developer` in /bank");
    write("/shop");
    // The rule is gone, and so is the job.
    c.cluster(ClusterRequest::CiForget { name: "shop".into() }).await.unwrap();
    let o = run("job", None, &[], &["plan", &folder]);
    assert_eq!(o.status.code(), Some(1), "{}", both(&o));

    // How GitHub is asked for a token: with the key of the job in it, and the password only in the header.
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/token?api=1", l.local_addr().unwrap());
    let asked: Arc<Mutex<String>> = Arc::default();
    let a = asked.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            answer(s, |head| {
                *a.lock().unwrap() = head.to_owned();
                (200, br#"{"value": "a.b.c"}"#.to_vec())
            })
            .await;
        }
    });
    let github = [("ACTIONS_ID_TOKEN_REQUEST_URL", url.as_str()), ("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "word")];
    let o = tokio::task::block_in_place(|| run("github", None, &github, &login));
    refused(o, "may not come in");
    let asked = asked.lock().unwrap().clone();
    assert!(asked.starts_with("GET /token?api=1&audience=kermanich%3Atest%3A"), "{asked}");
    assert!(asked.contains("authorization: bearer word"), "{asked}");
}
