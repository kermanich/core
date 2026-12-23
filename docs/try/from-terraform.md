# Coming from Terraform

Where the things that you know are here, what works differently, and what is missing. This is about AWS, the only cloud so far.

> **Nearly all of this has only met a simulated AWS.** In a real account a few trials were made on 2026-12-21, with a DNS record, a bucket and a part of a load balancer. No type of object is proven there from beginning to end. Do not point it at an account with something in it that you need, except for reading.

## What is what

| Terraform | Here |
|---|---|
| A resource | An object with `kind: AWS::S3::Bucket` and so on: the names and fields of CloudFormation, not those of the Terraform provider |
| A module | [A package](../develop/packages.md): a folder that several places take. Each one writes only what is different there |
| A workspace, a root module | A folder with a `target.yaml` for one account and one region |
| The state file | Kept by the members, with a history. There is no file to store, lock or repair |
| `terraform plan` | `kermanich plan <folder>` |
| `terraform apply` | `kermanich apply <folder>`, or a commit: the core reads Git by itself |
| `terraform import`, `import` blocks | `kermanich import aws` writes the files, for everything that it finds or for what a state names |
| `terraform destroy` | `retire: true` in `target.yaml`. It waits for a [signature](../operate/approvals.md) |
| `prevent_destroy` | The rule for everything that holds data, without writing it |
| Drift, seen at the next `plan` | Looked for all the time, each object at least once a day |
| `-target` | Not needed: each object goes on by itself, and one that fails holds up only those that need it |
| Terraform Enterprise, Atlantis | The core, its console, roles and approvals |
| Variables of a module | [Parameters](../develop/packages.md#1-the-package) of a package. Any other field the target writes itself: [same kind, same name](../develop/packages.md#3-what-else-is-different-there) |
| `for_each`, `count`, functions | Nothing. Files say what is, and calculate nothing |
| A data source | A reference to an object that is there: `{from: AWS::EC2::VPC/main}` |
| Provisioners | A [Job](../reference/kinds/Job.md) or a [Workflow](../reference/kinds/Workflow.md) |

## What will surprise you

- **It never stops working.** There is no moment of "apply" after which nobody looks. What somebody changes by hand is reported, or put back if you want that (`drift: correct`).
- **An object that cannot be read is not gone.** If a login has run out, nothing is planned to be made again.
- **Removing the folder deletes nothing.** Its objects stay, and are no longer looked after.
- **Programs and cloud are one.** A `Service` can name a bucket in `uses` and gets its address. It gets no login for it yet (planned).
- **A database is deleted only with a signature**, and with a last snapshot.

## Taking over what Terraform made

One root module after the other, the harmless ones first. Until step 5 kermanich only reads.

**1. Give it a login that can only read.** `kermanich doctor aws` says which rights are missing. [Rights in the account](../aws/rights.md#1-let-it-read) shows how to connect one.

**2. Write the files.** Take the state of one root module, on your own computer:

```sh skip="needs an AWS account. So far a test does this with a simulated one"
terraform show -json > state.json
kermanich import aws --account 123456789012 --region eu-north-1 \
  --to targets/shop --terraform state.json
rm state.json
```

**A state holds secrets.** It is read on your computer, and only kinds and identifiers go to the installation. Do not commit that file.

It writes a new folder and changes nothing in the account. About 90 types of Terraform are known. Whatever is not, or cannot be read, or would not be the same afterwards, **stays in Terraform**, and is named with the reason.

Without `--terraform` it takes everything that it finds of the kinds that you name, such as `--kind AWS::EC2::VPC`.

**3. Look for some days:**

```sh skip="needs an AWS account. So far a test does this with a simulated one"
kermanich plan targets/shop
kermanich apply targets/shop
kermanich status aws
```

After an import `target.yaml` says `manage: false`: objects are read and compared, and never written. The plan names no change in the account. What still differs, somebody has changed, or it is a fault of ours. Leave such objects to Terraform.

**4. Take them out of Terraform.** Never let both write the same object. The import has also written `shop-leave-terraform.sh` into the folder where you were. Read it, and run it in the folder of the root module. It keeps a copy of the state, forgets the objects there without deleting anything, and ends with a plan of Terraform. **That plan has to say that nothing changes.** Then remove their blocks from the code.

**5. Let kermanich write.** Set `manage: true` in `target.yaml`, plan, and apply. Only tags are written: the mark that these objects are ours.

> Do not run `terraform destroy`, and do not remove blocks before the script has run. Both delete the real thing.

### The way back

1. `manage: false` again, and apply.
2. Put the old blocks back into the code, and `shop-back-to-terraform.tf` beside them. It imports each object.
3. Write `ignore_tags { key_prefixes = ["kermanich:"] }` into the provider, or Terraform wants to remove our tags.
4. Its plan has to import and to change nothing. Then apply it.
5. `retire: true` in `target.yaml`. While `manage` is `false`, that only forgets the objects. It needs a signature, because it is everything at once.

Terraform itself has not run in any of our tests. The state in them was written by hand, in the documented form.

## What is missing

- **Other providers.** Cloudflare, GitHub, Datadog, Google Cloud, Azure and all the rest stay in Terraform.
- **Proof in a real account**, for nearly every type.
- **Several accounts in one plan.** One target is one account in one region.
- **A pull request for drift.** It is reported or put back.
- **Loops and conditions.** Write the objects out, or make the files with a program of yours and commit them.
- **Translating Terraform code.** The import reads the account and not your code, so names and comments of yours are lost.
