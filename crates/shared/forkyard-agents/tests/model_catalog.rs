//! Each CLI lists its own models. Asking must never start a turn.
use forkyard_agents::{AgentModel, EffortLevel, LaunchPlan, ModelCatalog, adapter, shell_plan};
use forkyard_core::Provider;
use serde_json::{Value, json};

fn list_claude_models(plan: &LaunchPlan) -> anyhow::Result<ModelCatalog> {
    adapter(Provider::Claude).list_models(plan)
}

fn list_codex_models(plan: &LaunchPlan) -> anyhow::Result<ModelCatalog> {
    adapter(Provider::Codex).list_models(plan)
}

fn python(directory: &std::path::Path, script: &str) -> LaunchPlan {
    let path = directory.join("cli.py");
    std::fs::write(&path, script).unwrap();
    let mut plan = shell_plan(directory);
    plan.executable = if cfg!(windows) { "python" } else { "python3" }.into();
    plan.args = vec!["-u".into(), path.into_os_string()];
    plan
}

fn requests(directory: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(directory.join("requests.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn names(models: &[AgentModel]) -> Vec<&str> {
    models.iter().map(|model| model.name.as_str()).collect()
}

fn levels(efforts: &[EffortLevel]) -> Vec<&str> {
    efforts.iter().map(|effort| effort.id.as_str()).collect()
}

const CODEX: &str = r#"
import json,sys
def model(slug,name,efforts,**more):
 return {'id':slug,'model':slug,'displayName':name,'description':name+' description','hidden':False,'isDefault':False,
  'supportedReasoningEfforts':[{'reasoningEffort':e,'description':e+' effort'} for e in efforts],**more}
pages={None:([model('gpt-6-luna','GPT-6-Luna',['low','medium']),
  model('gpt-reserve','GPT-Reserve',['low'],hidden=True),
  model('gpt-6.3-astra','GPT-6.3-Astra',['low','medium','high','ultra','persistent'],isDefault=True)],'more'),
 'more':([model('gpt-6.2-sol','GPT-6.2-Sol',['low','ultra']),model('gpt-6.2-astra','GPT-6.2-Astra',[])],None)}
for line in sys.stdin:
 r=json.loads(line)
 with open('requests.jsonl','a') as f:f.write(json.dumps(r)+'\n')
 m=r.get('method');i=r.get('id')
 if m=='initialized':continue
 if m=='initialize':result={}
 elif m=='model/list':
  data,cursor=pages[r['params'].get('cursor')]
  result={'data':data,'nextCursor':cursor}
 else:
  raise RuntimeError('Listing models must never start, resume, or run a turn: '+m)
 print(json.dumps({'id':i,'result':result}),flush=True)
"#;

#[test]
fn codex_lists_its_visible_models_newest_first_with_each_ones_effort_levels() {
    let directory = tempfile::tempdir().unwrap();
    let catalog = list_codex_models(&python(directory.path(), CODEX)).unwrap();
    assert_eq!(
        names(&catalog.models),
        [
            "GPT-6.3-Astra",
            "GPT-6.2-Sol",
            "GPT-6.2-Astra",
            "GPT-6-Luna"
        ]
    );
    assert_eq!(catalog.models[0].id, "gpt-6.3-astra");
    assert_eq!(catalog.models[0].description, "GPT-6.3-Astra description");
    // Levels are whatever Codex names, in its order, not a list of Forkyard's.
    assert_eq!(
        levels(&catalog.models[0].efforts),
        ["low", "medium", "high", "ultra", "persistent"]
    );
    assert_eq!(catalog.models[0].efforts[3].description, "ultra effort");
    assert_eq!(levels(&catalog.models[1].efforts), ["low", "ultra"]);
    assert!(catalog.models[2].efforts.is_empty());
    assert_eq!(catalog.default_efforts, catalog.models[0].efforts);
    assert!(requests(directory.path()).iter().all(|r| matches!(
        r["method"].as_str(),
        Some("initialize" | "initialized" | "model/list")
    )));
}

const CLAUDE: &str = r#"
import json,sys
def model(value,name,efforts,**more):
 m={'value':value,'displayName':name,'description':name+' description',**more}
 if efforts:m.update(supportsEffort=True,supportedEffortLevels=efforts)
 return m
all=['low','medium','high','xhigh','max']
models=[model('default','Default (recommended)',all),
 model('opus','Opus 5.5',all),model('fable','Fable 5.2',all),model('haiku','Haiku 5.5',all),
 model('claude-haiku-4-5-20251001','Haiku 4.5',None,overflow=True),
 model('claude-opus-4-6','Opus 4.6',['low','medium','high','max'],overflow=True),
 model('claude-fable-5-1','Fable 5.1',all,overflow=True),
 model('claude-opus-5','Opus 5',all,overflow=True)]
print(json.dumps({'type':'system','subtype':'hook_started'}),flush=True)
for line in sys.stdin:
 r=json.loads(line)
 with open('requests.jsonl','a') as f:f.write(json.dumps(r)+'\n')
 if r['type']!='control_request' or r['request']['subtype']!='initialize':
  raise RuntimeError('Listing models must never send a prompt: '+line)
 print(json.dumps({'type':'control_response','response':{'subtype':'success','request_id':'another'}}),flush=True)
 print(json.dumps({'type':'control_response','response':{'subtype':'success','request_id':r['request_id'],
  'response':{'commands':[],'models':models}}}),flush=True)
"#;

#[test]
fn claude_lists_its_current_models_in_its_own_order_and_earlier_ones_newest_first() {
    let directory = tempfile::tempdir().unwrap();
    let catalog = list_claude_models(&python(directory.path(), CLAUDE)).unwrap();
    assert_eq!(
        names(&catalog.models),
        [
            "Opus 5.5",
            "Fable 5.2",
            "Haiku 5.5",
            "Fable 5.1",
            "Opus 5",
            "Opus 4.6",
            "Haiku 4.5"
        ]
    );
    // The model is chosen by the name Claude Code takes for it.
    assert_eq!(catalog.models[0].id, "opus");
    assert_eq!(catalog.models[6].id, "claude-haiku-4-5-20251001");
    assert_eq!(
        levels(&catalog.models[5].efforts),
        ["low", "medium", "high", "max"]
    );
    assert!(catalog.models[6].efforts.is_empty());
    // "Default" is Forkyard's own first choice, with the levels it would get.
    assert_eq!(
        levels(&catalog.default_efforts),
        ["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        requests(directory.path()),
        [
            json!({"type": "control_request", "request_id": "forkyard-models",
            "request": {"subtype": "initialize"}})
        ]
    );
}

#[test]
fn a_cli_that_cannot_list_models_says_so_instead_of_waiting() {
    let directory = tempfile::tempdir().unwrap();
    // An older Claude Code rejects the options and exits.
    let error = list_claude_models(&python(directory.path(), "import sys\nsys.exit(1)\n"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("Update Claude Code"), "{error}");
    let refused = r#"
import json,sys
for line in sys.stdin:
 r=json.loads(line)
 print(json.dumps({'type':'control_response','response':{'subtype':'error','request_id':r['request_id'],'error':'Not signed in'}}),flush=True)
"#;
    let error = list_claude_models(&python(directory.path(), refused))
        .unwrap_err()
        .to_string();
    assert_eq!(error, "Claude Code: Not signed in");
    let mut missing = shell_plan(directory.path());
    missing.executable = directory.path().join("no-such-cli").into_os_string();
    missing.args.clear();
    for error in [
        list_claude_models(&missing).unwrap_err(),
        list_codex_models(&missing).unwrap_err(),
    ] {
        assert!(error.to_string().contains("installed?"), "{error}");
    }
}
