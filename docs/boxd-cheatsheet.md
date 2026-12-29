# boxd command cheat sheet

> **Important:** boxd is useful for coding, notes/README work, and Discord during the hackathon. It is **not** a valid host for the virtax worker / `virtax-install` (its custom kernel has no matching kernel headers/modules for `virtax-host-dkms`).

## Daily essentials

```bash
boxd machine ls                      # alias: boxd ls
boxd machine ls --json | jq          # scriptable output
boxd machine get <name-or-id>        # alias: info
boxd manage usage                    # per-machine usage + estimated cost
boxd manage usage --since 7d         # last 7 days
boxd manage billing                  # plan, balance
boxd manage billing activity         # actual charges/credits
```

Add `--region all` to machine/snapshot/disk lists when checking across regions:

```bash
boxd machine ls --region all
```

## Create and enter

```bash
boxd machine new dev                 # fresh machine named dev
boxd machine new dev --auto-destroy-timeout 3600   # self-destruct after 1h (irreversible)
boxd machine connect dev             # interactive shell (alias: ssh)
boxd machine exec dev -- uname -a    # run one command
boxd machine exec dev -- sh -c 'ls -la'
boxd machine cp ./local.txt dev:/tmp/local.txt
boxd machine cp dev:/tmp/local.txt ./local.txt
```

## Lifecycle

```bash
boxd machine stop dev                # disk persists; memory/processes lost
boxd machine start dev
boxd machine reboot dev
boxd machine pause dev               # warm standby, fast resume
boxd machine resume dev
boxd machine hibernate dev           # cold snapshot to disk
boxd machine wake dev
boxd machine remove dev -y           # permanently destroy; -y required in scripts
boxd machine rm dev -y               # alias
```

## Fork, snapshot, checkpoint

```bash
boxd machine fork dev dev-fork       # instant copy (memory + disk)
boxd snapshots save dev base         # named snapshot
boxd snapshots ls
boxd machine new copy --from-snapshot base
boxd snapshots rm base -y

boxd machine checkpoint save dev before-upgrade
boxd machine checkpoint ls dev
boxd machine checkpoint restore dev before-upgrade
boxd machine checkpoint rm dev before-upgrade
```

## Web ports and viewing

```bash
boxd machine proxy add dev 8080      # publish a port
boxd machine proxy ls
boxd machine proxy rm dev 8080
boxd machine desktop dev             # open live desktop in browser
```

## Cleanup and scripting tips

```bash
boxd machine ls
boxd machine remove dev -y
boxd machine remove --label temp=1 -y   # bulk remove by label
boxd auth org members                   # see org/roster
```

Useful habits:

- Put `--json` on any command and pipe to `jq` for IDs.
- Give temporary machines a label and/or `--auto-destroy-timeout` so they don't sit around burning credit.
- `boxd machine remove` is irreversible; in scripts always pass `-y`.
- Check `boxd machine ls` before and after testing to make sure nothing is left running or billing.
