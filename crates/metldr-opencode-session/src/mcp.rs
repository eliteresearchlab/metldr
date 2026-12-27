use crate::{Result, invalid};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};

pub enum McpServer {
    Http {
        name: String,
        url: String,
        headers: Vec<(String, String)>,
    },
    Stdio {
        name: String,
        command: PathBuf,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
}

/// The servers as OpenCode configuration (`{"mcp": {...}}`), each with Code Mode off so its
/// tools are direct tool calls. ACP's `mcpServers` cannot turn Code Mode off, and under it
/// OpenCode lists only part of a server's tools, each callable only from model-written script.
pub(crate) fn config(servers: &[McpServer]) -> Result<Value> {
    if servers.len() > 16 {
        return Err(invalid("too many OpenCode MCP servers"));
    }
    let mut names = BTreeSet::new();
    let mut result = serde_json::Map::with_capacity(servers.len());
    for server in servers {
        let name = match server {
            McpServer::Http { name, .. } | McpServer::Stdio { name, .. } => name,
        };
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            || !names.insert(name)
        {
            return Err(invalid("invalid or duplicate OpenCode MCP server name"));
        }
        result.insert(name.clone(), match server {
            McpServer::Http { url, headers, .. } => {
                if !(url.starts_with("http://") || url.starts_with("https://"))
                    || url.len() > 2048
                    || url.bytes().any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
                    || url
                        .split_once("://")
                        .is_none_or(|(_, rest)| rest.split(['/', '?', '#']).next().is_none_or(str::is_empty))
                    || headers.len() > 32
                {
                    return Err(invalid("invalid OpenCode HTTP MCP configuration"));
                }
                let mut keys = BTreeSet::new();
                for (key, value) in headers {
                    if key.is_empty()
                        || key.len() > 128
                        || !key.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric()
                                || b"!#$%&'*+-.^_`|~".contains(&byte)
                        })
                        || value.len() > 8192
                        || value.bytes().any(|byte| byte.is_ascii_control())
                        || !keys.insert(key.to_ascii_lowercase())
                    {
                        return Err(invalid("invalid OpenCode HTTP MCP headers"));
                    }
                }
                json!({"type":"remote","url":url,"headers":headers.iter().map(|(key, value)| (key.clone(), Value::from(value.as_str()))).collect::<serde_json::Map<_, _>>(),"oauth":false,"codemode":false})
            }
            McpServer::Stdio { command, args, env, .. } => {
                let command = command
                    .to_str()
                    .filter(|path| command.is_absolute() && path.len() <= 2048 && !path.contains('\0'))
                    .ok_or_else(|| invalid("invalid OpenCode stdio MCP command"))?;
                if args.len() > 64
                    || args.iter().any(|arg| arg.len() > 4096 || arg.contains('\0'))
                    || env.len() > 32
                {
                    return Err(invalid("invalid OpenCode stdio MCP arguments or environment"));
                }
                let mut keys = BTreeSet::new();
                for (key, value) in env {
                    if key.is_empty()
                        || key.len() > 128
                        || !key.bytes().enumerate().all(|(index, byte)| {
                            byte == b'_' || byte.is_ascii_alphabetic() || (index > 0 && byte.is_ascii_digit())
                        })
                        || value.len() > 8192
                        || value.contains('\0')
                        || !keys.insert(key)
                    {
                        return Err(invalid("invalid OpenCode stdio MCP environment"));
                    }
                }
                let mut line = vec![command.to_owned()];
                line.extend(args.iter().cloned());
                json!({"type":"local","command":line,"environment":env.iter().map(|(key, value)| (key.clone(), Value::from(value.as_str()))).collect::<serde_json::Map<_, _>>(),"codemode":false})
            }
        });
    }
    let config = json!({"mcp": result});
    if serde_json::to_vec(&config)?.len() > 128 * 1024 {
        return Err(invalid("OpenCode MCP declarations exceed size limit"));
    }
    Ok(config)
}

pub(super) fn inline(mut config: Value) -> String {
    let mut inline = std::env::var("OPENCODE_CONFIG_CONTENT")
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let (Some(existing), Some(servers)) =
        (inline["mcp"].as_object_mut(), config["mcp"].as_object_mut())
    {
        existing.append(servers);
    } else {
        inline["mcp"] = config["mcp"].take();
    }
    inline.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_validate_and_encode_as_direct_opencode_config() {
        let executable = std::env::current_exe().unwrap();
        let servers = [
            McpServer::Http {
                name: "web_search".into(),
                url: "https://example.test/mcp".into(),
                headers: vec![("Authorization".into(), "secret".into())],
            },
            McpServer::Stdio {
                name: "local".into(),
                command: executable.clone(),
                args: vec!["--serve".into()],
                env: vec![("TOKEN".into(), "secret".into())],
            },
        ];
        assert_eq!(
            config(&servers).unwrap(),
            json!({"mcp":{
                "web_search":{"type":"remote","url":"https://example.test/mcp","headers":{"Authorization":"secret"},"oauth":false,"codemode":false},
                "local":{"type":"local","command":[executable,"--serve"],"environment":{"TOKEN":"secret"},"codemode":false}
            }})
        );
        assert!(
            config(&[McpServer::Stdio {
                name: "local".into(),
                command: "relative".into(),
                args: vec![],
                env: vec![],
            }])
            .is_err()
        );
        assert!(
            config(&[McpServer::Http {
                name: "web".into(),
                url: "https://example.test".into(),
                headers: vec![
                    ("X-Test".into(), "ok".into()),
                    ("x-test".into(), "no".into())
                ],
            }])
            .is_err()
        );
        assert!(
            config(&[
                McpServer::Stdio {
                    name: "same".into(),
                    command: executable.clone(),
                    args: vec![],
                    env: vec![],
                },
                McpServer::Stdio {
                    name: "same".into(),
                    command: executable,
                    args: vec![],
                    env: vec![],
                },
            ])
            .is_err()
        );
        assert!(
            config(&[McpServer::Http {
                name: "web".into(),
                url: "https://example.test".into(),
                headers: vec![("X-Test".into(), "ok\r\ninjected: yes".into())],
            }])
            .is_err()
        );
    }
}
