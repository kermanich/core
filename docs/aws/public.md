# The way in for your users

> **This has only met a simulated AWS**, and nothing of this page was carried out in a real account. Take an empty account for it, and look at what it costs each day.

A balancer of AWS in front of the machines, and a public name with a certificate. The network, its subnets and the group of the machines were printed when you made the [first machines](from-empty.md#1-the-first-machines). A zone of Route 53 for your domain has to be there.

```yaml
kind: Entry
name: public
spec:
  class: aws
  aws:
    vpc: vpc-0123456789abcdef0
    subnets: [subnet-0123456789abcdef0, subnet-0123456789abcdef1]
    machines: [sg-0123456789abcdef0]
---
kind: Domain
name: shop
spec:
  dnsName: shop.example.com
  visibility: public
  class: aws
  to: Entry/public
  aws: {zone: Z0123456789ABCDEFGHIJ}
  certificate: {from: acme, authority: letsencrypt-staging, agreeToTerms: true}
```

`machines` is the `SecurityGroup` of the first machines. The entry lets its balancer into that group, on the ports of the proxy and for nobody else. When the entry goes, so do these rules.

Begin with `letsencrypt-staging`. When the name answers, change it to `letsencrypt` for a certificate that browsers believe.

All fields: [Entry](../reference/kinds/Entry.md), [Domain](../reference/kinds/Domain.md).
