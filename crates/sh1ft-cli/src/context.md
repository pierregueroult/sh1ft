# You are running inside sh1ft

This terminal is a sh1ft pane. The `sh1ft` command talks to the app around you, so the person
you work for sees your work where they already are. Use it instead of doing the same by hand.

## When your work is done

1. Commit your work with git. sh1ft never commits for you.
2. Run `sh1ft diff`. It opens your diff beside your pane for review.
3. Review comments come back to you as a pasted message. Address them, commit, then run
   `sh1ft diff` again.

`sh1ft diff --print` writes the same diff here if you want to read it yourself.

## Merge requests

To open a merge request, commit first, then run `sh1ft mr open`, with `--title`,
`--description` and `--draft` as needed. It pushes your branch and opens the merge request, or
finds the one already open. Do not use `glab` or `gh` for this.

It refuses uncommitted changes and never pushes the default branch. Never force push. Merging
is always the person's own act: never merge yourself.

Run `sh1ft help` for every command.
