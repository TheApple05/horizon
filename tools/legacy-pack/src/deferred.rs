//! Discover deferred registrations by running the pinned mod's holder initializers.
//! The queue is transactional. No supplier is executed before its registry event.
use crate::{crops::MOD_HASH, verified::Verified};
use horizon_native_java::{ExecutionBudget, Host, MethodRef, NativeError, NativeJar, Value};
use serde_json::{Value as Json, json};
use std::{path::Path, time::Duration};

const IRON: &str = "fbf78a16b427b41609fd51a6480ab5c9d82ccfc61dbf41842af273efc13ae3d8";
const FORGE: &str = "abf5fb5881bcb1a10aef6df40fad687fcd507722bf4c0525285545ec8cdbd1f0";
const REGISTRIES: &str = "net/minecraftforge/registries/ForgeRegistries";
const REGISTRY_TYPE: &str = "Lnet/minecraftforge/registries/IForgeRegistry;";
const DEFERRED: &str = "net/minecraftforge/registries/DeferredRegister";
const CREATE: &str = "(Lnet/minecraftforge/registries/IForgeRegistry;Ljava/lang/String;)Lnet/minecraftforge/registries/DeferredRegister;";
const REGISTER: &str =
    "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/minecraftforge/fml/RegistryObject;";

fn handle(key: &str) -> Value {
    Value::Ref(Some(key.to_owned()))
}

struct Queue<'a> {
    namespace: &'a str,
    registry: &'a str,
    created: bool,
    entries: Vec<(String, Value)>,
}

impl<'a> Queue<'a> {
    fn new(namespace: &'a str, registry: &'a str) -> Self {
        Self {
            namespace,
            registry,
            created: false,
            entries: Vec::new(),
        }
    }
}

impl Host for Queue<'_> {
    fn get_static(&mut self, m: &MethodRef) -> Result<Value, NativeError> {
        if m.owner == REGISTRIES && m.name == self.registry && m.descriptor == REGISTRY_TYPE {
            return Ok(handle(self.registry));
        }
        Err(NativeError::UnknownHostCall(m.clone()))
    }

    fn invoke(&mut self, m: &MethodRef, args: &[Value]) -> Result<Value, NativeError> {
        if m.owner == DEFERRED
            && m.name == "create"
            && m.descriptor == CREATE
            && args == [handle(self.registry), handle(self.namespace)]
            && !self.created
        {
            self.created = true;
            return Ok(handle(DEFERRED));
        }
        Err(NativeError::UnknownHostCall(m.clone()))
    }

    fn invoke_instance(
        &mut self,
        m: &MethodRef,
        this: &Value,
        args: &[Value],
    ) -> Result<Value, NativeError> {
        // java.lang.Object's no-argument constructor initializes no fields.
        if m.owner == "java/lang/Object"
            && m.name == "<init>"
            && m.descriptor == "()V"
            && args.is_empty()
            && !matches!(this, Value::Ref(None))
        {
            return Ok(Value::Void);
        }
        if self.created
            && m.owner == DEFERRED
            && m.name == "register"
            && m.descriptor == REGISTER
            && *this == handle(DEFERRED)
            && let [
                Value::Ref(Some(path)),
                supplier @ (Value::Ref(Some(_)) | Value::Host(_)),
            ] = args
            && !path.is_empty()
            && path
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_/.-".contains(&c))
        {
            let name = format!("{}:{path}", self.namespace);
            if self.entries.iter().any(|(id, _)| *id == name) {
                return Err(NativeError::UncaughtException {
                    class: "java/lang/IllegalArgumentException".into(),
                    message: Some(format!("duplicate registration {name}")),
                    frame: None,
                });
            }
            self.entries.push((name.clone(), supplier.clone()));
            return Ok(handle(&format!("registry_object:{name}")));
        }
        Err(NativeError::UnknownHostCall(m.clone()))
    }
}

fn discover(
    archive: &mut Verified,
    namespace: &str,
    registry: &str,
    holder: &str,
) -> Result<Vec<String>, String> {
    let class = archive.parsed(holder)?;
    if class.name != holder || class.method("<clinit>", "()V").is_none() {
        return Err(format!("missing holder initializer {holder}"));
    }
    let jar = NativeJar::from_classes([class]);
    let mut queue = Queue::new(namespace, registry);
    let budget = ExecutionBudget::deterministic(500_000, Duration::from_secs(3));
    jar.execute_with_budget(holder, Some("<init>"), "main", &mut queue, &budget)
        .map_err(|e| format!("{holder} after {} entries: {e}", queue.entries.len()))?;
    if queue.entries.is_empty() {
        return Err(format!("empty registration queue for {holder}"));
    }
    Ok(queue.entries.into_iter().map(|(id, _)| id).collect())
}

pub fn run(forge: &Path, iron: &Path, chaos: &Path) -> Result<Json, String> {
    let mut api = Verified::open(forge, FORGE, "Forge 1.16.5-36.2.35 universal")?;
    let abi = api.parsed(DEFERRED)?;
    if !abi.method("create", CREATE).is_some_and(|m| m.is_static())
        || !abi
            .method("register", REGISTER)
            .is_some_and(|m| !m.is_static())
    {
        return Err("missing Forge 36.2.35 registration methods".into());
    }
    let mut chests = Verified::open(iron, IRON, "Iron Chests 1.16.5-11.2.21")?;
    let mut ca = Verified::open(chaos, MOD_HASH, "Chaos Awakens 1.16.5-0.12.1.1")?;
    let containers = discover(
        &mut chests,
        "ironchest",
        "CONTAINERS",
        "com/progwml6/ironchest/common/inventory/IronChestsContainerTypes",
    )?;
    let tiles = discover(
        &mut chests,
        "ironchest",
        "TILE_ENTITIES",
        "com/progwml6/ironchest/common/block/tileentity/IronChestsTileEntityTypes",
    )?;
    let machines = discover(
        &mut ca,
        "chaosawakens",
        "CONTAINERS",
        "io/github/chaosawakens/common/registry/CAContainerTypes",
    )?;
    let sounds = discover(
        &mut ca,
        "chaosawakens",
        "SOUND_EVENTS",
        "io/github/chaosawakens/common/registry/CASoundEvents",
    )?;
    if containers.len() != 8
        || tiles.len() != 8
        || !containers.iter().all(|id| tiles.contains(id))
        || machines.len() != 3
        || sounds.len() != 177
    {
        return Err(format!(
            "unexpected registration counts {}, {}, {}, {}",
            containers.len(),
            tiles.len(),
            machines.len(),
            sounds.len()
        ));
    }
    Ok(
        json!({"minecraft":"1.16.5","forge":"36.2.35","forge_sha256":FORGE,
        "status":"queued_only","supplier_invocations":0,
        "ironchest":{"sha256":IRON,"containers":containers,"tile_entities":tiles},
        "chaosawakens":{"sha256":MOD_HASH,"containers":machines,"sound_events":sounds}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_register_once_on_the_matching_deferred_registry() {
        let mut q = Queue::new("ironchest", "CONTAINERS");
        let mut m = MethodRef {
            owner: DEFERRED.into(),
            name: "create".into(),
            descriptor: CREATE.into(),
        };
        assert!(
            q.invoke(&m, &[handle("SOUND_EVENTS"), handle("ironchest")])
                .is_err()
        );
        let receiver = q
            .invoke(&m, &[handle("CONTAINERS"), handle("ironchest")])
            .unwrap();
        m.name = "register".into();
        m.descriptor = REGISTER.into();
        let args = [handle("iron_chest"), handle("supplier")];
        assert!(
            q.invoke_instance(&m, &receiver, &[handle("iron_chest"), Value::Ref(None)])
                .is_err()
        );
        q.invoke_instance(&m, &receiver, &args).unwrap();
        assert!(q.invoke_instance(&m, &receiver, &args).is_err());
        assert_eq!(q.entries.len(), 1);
    }
}
