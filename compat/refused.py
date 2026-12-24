"""Which tests of the core are refused while programs from before may come back: see run.sh.

refused.py <output of cargo test> <refused.txt>. Each test in the list orders something new, so it has to fail, and it has
to say why. Any other failure is something that the core does by itself, or a sentence that is missing. `module::*` is for
a module that is only about new things: its tests may fail, if they say why."""
import fnmatch, pathlib, re, sys

log, wanted = pathlib.Path(sys.argv[1]).read_text(), pathlib.Path(sys.argv[2]).read_text()
wanted = {l.split()[0] for l in wanted.splitlines() if l and not l.startswith("#")}
whole = [w for w in wanted if w.endswith("::*")]
wanted -= set(whole)
if "test result:" not in log:
    sys.exit("the tests did not run:\n" + log[-3000:])
said = dict(re.findall(r"^---- (\S+) stdout ----\n(.*?)(?=^---- |^failures:$|\Z)", log, re.M | re.S))
failed = set(re.findall(r"^test (\S+) \.\.\. FAILED$", log, re.M))
wanted |= {t for t in failed if any(fnmatch.fnmatchcase(t, w) for w in whole)}
bad = [f"no test of {w} was refused, so the line can go" for w in whole if not any(fnmatch.fnmatchcase(t, w) for t in failed)]
bad += [f"{t} fails, and is not in refused.txt:\n{said.get(t, '')[:1500]}" for t in sorted(failed - wanted)]
bad += [f"{t} is in refused.txt and does not fail" for t in sorted(wanted - failed)]
why = re.compile("finish the upgrade first|UpgradeNotFinished|upgrade finish", re.I)
bad += [f"{t} fails, and does not say why:\n{said.get(t, '')[:1500]}" for t in sorted(failed & wanted) if not why.search(said.get(t, ""))]
print(f"{len(failed)} tests were refused, {len(bad)} faults")
if bad:
    sys.exit("\n".join(bad))
