# An example for kermanich

A small service, described in files. A server with [kermanich](https://github.com/kermanich/core) reads this repository and runs what is on `main`.

- `targets/demo/target.yaml` says which installation applies this folder.
- `targets/demo/hello.yaml` is the service: three copies, a port, and a route for `hello.example.com`.
- `.github/workflows/kermanich.yml` checks the files of each pull request.

Try it on a fresh server with Debian 13:

```sh
curl -fsSL https://kermanich.github.io/get/install.sh | sudo sh -s -- --server \
  --installation example --source https://github.com/kermanich/example.git
curl --resolve hello.example.com:80:127.0.0.1 http://hello.example.com/
```

To change something, fork this repository, name your fork with `--source`, and edit the files. What lies on `main` is applied within a few minutes.

Our own test opens a pull request here, merges it and looks at a server. So the word in the answer changes now and then.
