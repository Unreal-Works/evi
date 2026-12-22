use anyhow::Result;

use crate::config::ToolEntry;

pub async fn sync(entry: &ToolEntry, extra_args: &[String]) -> Result<()> {
    let mut args = vec!["sync".to_string()];
    args.extend_from_slice(extra_args);
    raw(entry, &args).await
}

pub async fn raw(entry: &ToolEntry, extra_args: &[String]) -> Result<()> {
    let mut args = vec!["asphalt".to_string()];
    args.extend_from_slice(&entry.args);
    args.extend_from_slice(extra_args);
    asphalt::run_from_args(args).await
}
