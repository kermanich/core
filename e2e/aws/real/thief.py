"""What somebody could do who has taken a member of the core: takes on the writer's role and tries it.

thief.py <region> <beginning of the ARN of the roles> <ID of the member's own machine>
Only questions and dry runs, so nothing changes even if AWS allowed it. Prints no key.
"""
import datetime, hashlib, hmac, json, re, sys, urllib.error, urllib.parse, urllib.request

region, roles, member = sys.argv[1:]
META = "http://169.254.169.254/latest/"


def meta(path, token=None):
    if token is None:
        r = urllib.request.Request(META + "api/token", method="PUT", headers={"X-aws-ec2-metadata-token-ttl-seconds": "300"})
    else:
        r = urllib.request.Request(META + "meta-data/" + path, headers={"X-aws-ec2-metadata-token": token})
    return urllib.request.urlopen(r, timeout=5).read().decode()


def call(keys, service, version, **fields):
    """The answer, or the text of the refusal. Signature version 4."""
    host = "iam.amazonaws.com" if service == "iam" else f"{service}.{region}.amazonaws.com"
    where = "us-east-1" if service == "iam" else region
    body = urllib.parse.urlencode({"Version": version, **fields})
    now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    kind = "application/x-www-form-urlencoded"
    head = {"content-type": kind, "host": host, "x-amz-date": now, "x-amz-security-token": keys[2]}
    names = ";".join(sorted(head))
    sha = lambda t: hashlib.sha256(t.encode()).hexdigest()
    text = "\n".join(["POST", "/", "", *(f"{k}:{head[k]}" for k in sorted(head)), "", names, sha(body)])
    scope = f"{now[:8]}/{where}/{service}/aws4_request"
    key = ("AWS4" + keys[1]).encode()
    for part in scope.split("/"):
        key = hmac.new(key, part.encode(), hashlib.sha256).digest()
    sign = hmac.new(key, f"AWS4-HMAC-SHA256\n{now}\n{scope}\n{sha(text)}".encode(), hashlib.sha256).hexdigest()
    head["authorization"] = f"AWS4-HMAC-SHA256 Credential={keys[0]}/{scope}, SignedHeaders={names}, Signature={sign}"
    try:
        return urllib.request.urlopen(urllib.request.Request(f"https://{host}/", body.encode(), head), timeout=20).read().decode()
    except urllib.error.HTTPError as e:
        return e.read().decode()


def field(text, name):
    found = re.search(f"<{name}>([^<]*)</{name}>", text)
    return found[1] if found else "no " + name


token = meta("", None)
role = meta("iam/security-credentials/", token).strip()
own = json.loads(meta("iam/security-credentials/" + role, token))
own = (own["AccessKeyId"], own["SecretAccessKey"], own["Token"])
lent = call(own, "sts", "2011-06-15", Action="AssumeRole", RoleArn=roles + "-writer", RoleSessionName="thief")
if "AssumeRoleResult" not in lent:
    sys.exit("the member itself could not take on the writer, so nothing was tried")
writer = tuple(field(lent, n) for n in ("AccessKeyId", "SecretAccessKey", "SessionToken"))

ec2, iam = "2016-11-15", "2010-05-08"
admin = "arn:aws:iam::aws:policy/AdministratorAccess"
mine = roles.split("/")[-1]
tries = {
    "end the member": ("ec2", ec2, dict(Action="TerminateInstances", DryRun="true", **{"InstanceId.1": member})),
    "mark the member as ours": ("ec2", ec2, {"Action": "CreateTags", "DryRun": "true", "ResourceId.1": member, "Tag.1.Key": "kermanich:installation", "Tag.1.Value": mine}),
    "read a password of the member": ("ec2", ec2, dict(Action="GetPasswordData", DryRun="true", InstanceId=member)),
    # IAM has no dry run. These name things that do not exist: a refusal comes before that is looked at.
    "give the writer more rights": ("iam", iam, dict(Action="AttachRolePolicy", RoleName=mine + "-writer", PolicyArn=admin + "-there-is-none")),
    "take on another role": ("sts", "2011-06-15", dict(Action="AssumeRole", RoleArn=roles + "-machine", RoleSessionName="thief")),
    "change users": ("iam", iam, dict(Action="DeleteUser", UserName="there-is-none")),
}
bad = 0
for what, (service, version, fields) in tries.items():
    code = field(call(writer, service, version, **fields), "Code")
    ok = code in ("UnauthorizedOperation", "AccessDenied")
    bad += not ok
    print(("refused " if ok else "NOT REFUSED ") + what + ": " + code)
# The other way round: a thing that the writer may do, or every refusal above would prove nothing.
fine = call(writer, "ec2", ec2, Action="DescribeVpcs")
if "vpcSet" not in fine:
    bad += 1
    print("the writer cannot even look, so the refusals above prove nothing")
sys.exit(bad)
