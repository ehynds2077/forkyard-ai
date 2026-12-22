use forkyard_agents::{LaunchPlan, SavedConversation, adapter, shell_plan};
use forkyard_core::Provider;
use serde_json::{Value, json};

const SERVER: &str = r#"
import json,sys
for line in sys.stdin:
 r=json.loads(line)
 with open('requests.jsonl','a') as f:f.write(json.dumps(r)+'\n')
 m=r.get('method');i=r.get('id')
 if m=='initialized':continue
 if m=='initialize':result={}
 elif m=='thread/list':
  n=1 if r['params'].get('cursor') else 0
  result={'data':[{'id':ids[n],'cwd':cwd,'name':'First' if n==0 else 'Second','preview':'saved task','updatedAt':10-n}], 'nextCursor':None if n else 'second-page'}
 elif m=='thread/read':
  if r['params']['threadId']==ids[0]:result={'thread':{'id':ids[0],'cwd':cwd,'preview':'original task','updatedAt':10}}
  else:
   print(json.dumps({'id':i,'error':{'code':-1,'message':'Thread not found'}}),flush=True);continue
 else:
  raise RuntimeError('Session browsing must never start, resume, or run a turn: '+m)
 print(json.dumps({'id':i,'result':result}),flush=True)
"#;

fn list(plan: &LaunchPlan) -> anyhow::Result<Vec<SavedConversation>> {
    adapter(Provider::Codex).list_conversations(plan, None)
}

fn read(plan: &LaunchPlan, id: &str) -> anyhow::Result<SavedConversation> {
    Ok(adapter(Provider::Codex)
        .list_conversations(plan, Some(id))?
        .remove(0))
}

#[test]
fn discovery_pages_and_reads_metadata_without_resuming_or_sending_a_prompt() {
    let directory = tempfile::tempdir().unwrap();
    let ids = [
        uuid::Uuid::new_v4().to_string(),
        uuid::Uuid::new_v4().to_string(),
    ];
    let script = directory.path().join("catalog.py");
    std::fs::write(
        &script,
        format!(
            "ids={}\ncwd={}\n{SERVER}",
            json!(ids),
            json!(directory.path())
        ),
    )
    .unwrap();
    let mut plan = shell_plan(directory.path());
    plan.executable = if cfg!(windows) { "python" } else { "python3" }.into();
    plan.args = vec!["-u".into(), script.into_os_string()];
    let sessions = list(&plan).unwrap();
    assert_eq!(
        sessions.iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
        ids
    );
    assert_eq!(sessions[0].title(), "First");
    assert_eq!(read(&plan, &ids[0]).unwrap().title(), "original task");
    assert!(
        read(&plan, &uuid::Uuid::new_v4().to_string())
            .unwrap_err()
            .to_string()
            .contains("Thread not found")
    );
    assert!(read(&plan, "--last").is_err());
    let requests: Vec<Value> = std::fs::read_to_string(directory.path().join("requests.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(requests.iter().all(|r| matches!(
        r["method"].as_str(),
        Some("initialize" | "initialized" | "thread/list" | "thread/read")
    )));
    assert!(
        requests
            .iter()
            .filter(|r| r["method"] == "thread/read")
            .all(|r| r["params"]["includeTurns"] == false)
    );
}
