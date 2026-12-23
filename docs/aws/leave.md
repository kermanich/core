# Take everything away in AWS

> **This has only met a simulated AWS**, and nothing of this page was carried out in a real account. Take an empty account for it, and look at what it costs each day.

Do it in this order, or something stays behind and goes on costing money.

1. **What kermanich has made.** Write `retire: true` into the `target.yaml` of each target with `aws:` and apply it. It waits for your signature, because it is everything at once. `kermanich status` shows what waits. Then ask AWS what is still there:

   ```sh skip="needs the machines in AWS. A test does it with a simulated account"
   kermanich cloud left aws --account 123456789012 --region eu-central-1
   ```

   It names everything that carries our mark. When nothing is left, it prints the next steps. Databases leave a last snapshot on purpose, which costs money until you delete it. The command that shows them is printed too.
2. **The rights:**

   ```sh skip="needs the machines in AWS. A test does it with a simulated account"
   sudo kermanich cloud disconnect aws --account 123456789012 --region eu-central-1
   ```

   That deletes nothing in AWS. It prints the commands for you that do. If the stack cannot be deleted, something from step 1 is still there.
3. **The machines**, with everything on them. They are protected against deleting, except with `--trial`. Take the protection off each one, and delete the stack:

   > After this command the machines, the store and all volumes on them are gone. Only a backup in another place is left.

   ```sh skip="needs the machines in AWS"
   aws ec2 modify-instance-attribute --region eu-central-1 \
     --instance-id <instance> --no-disable-api-termination
   aws cloudformation delete-stack --region eu-central-1 \
     --stack-name kermanich-prod-start
   ```

4. **Look the next day** at the costs in the account. One command for all of this is (planned).
