# Tokens for others

A program can prove to a service outside who it is, without a stored password. It gets a token that is valid for a short time and is renewed by itself. AWS and others accept such tokens (OpenID Connect).

In the `pod` of the program:

```yaml part
identity: {tokens: [{audience: sts.amazonaws.com, file: aws}]}
```

The token stands in `/run/identity/aws`. Let the program read the file each time, because it changes.

The other side has to be able to check it. For that, two files with public keys must be readable on the internet, at an address of yours:

```sh skip="needs an address of yours that others can read"
kermanich identity issuer https://id.example.com
kermanich identity files /root/public
```

Put what is in `/root/public` there. `kermanich identity` says whether the files outside are right. When you change the key, publish them again: [the commands](../reference/commands.md#kermanich-identity).

> Tested with a program that checks such tokens. No real cloud was asked yet.
