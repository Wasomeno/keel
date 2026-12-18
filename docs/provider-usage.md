# Provider usage limits

Open the relevant provider tab in the model picker, or open Settings → Accounts. Each bar shows the allowance left for one usage window. Hover over a meter below the provider tabs to see its reset time, or view reset times directly in Accounts. Amber means less than 20% remains and red means less than 5%. Countdown times are approximate. Keel caches each result for one minute while these surfaces are open. It hides unsupported or unavailable limits and never calculates subscription usage from chat token counts.

## ChatGPT

Sign in to OpenAI with a ChatGPT subscription in Keel. Keel uses the signed-in account for a read-only request to the [Codex usage endpoint](https://github.com/openai/codex/blob/main/codex-rs/backend-client/src/client/rate_limit_resets.rs). This endpoint can change. The panel shows the main account windows. Separate model allowances, API key throughput and billing credits are excluded.

## Factory Droid

Keel needs Droid installed and a credential with access to [Factory billing limits](https://docs.factory.com/api-reference/organization). It checks `FACTORY_BEARER_TOKEN` and then `FACTORY_API_KEY` in the app process environment. Use a credential for the same account as Droid. A Finder launch may have different environment variables from a terminal launch.

The panel shows capped Standard and Core windows. Depending on the plan they can apply to a user or an entire organization. Keel does not read Droid's private credential files.

## Claude Code

The optional [status line helper](../scripts/claude-usage.py) requires Python 3 and an interactive Claude Code session that reports [rate limits](https://code.claude.com/docs/en/statusline). The ACP adapter alone does not publish the status line. Use the same signed-in account for both. Keel does not change Claude settings.

To use the helper as your status line, add this field to your Claude Code user settings, replacing the path with the absolute path to the helper.

```json
{
  "statusLine": {
    "type": "command",
    "command": "python3 '/absolute/path/to/keel/scripts/claude-usage.py'"
  }
}
```

If you already have a status line script, keep it and pass a copy of its original JSON input to the helper with stdout redirected to `/dev/null`. The helper writes only numeric allowance fields, reset times and an observation timestamp to `~/.cache/keel/claude-usage.json` with owner-only permissions. Keel ignores snapshots older than five minutes. Remove the helper invocation to stop sharing updates.
