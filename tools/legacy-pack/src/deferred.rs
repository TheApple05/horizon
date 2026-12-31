//! Discover deferred registrations by running the pinned mod's holder initializers.
//! The queue is transactional. No supplier is executed before its registry event.
use crate::{crops::MOD_HASH, verified::Verified};
use horizon_native_java::{
    ExecutionBudget, Host, HostKind, MethodRef, NativeError, NativeJar, Value,
};
use serde_json::{Value as Json, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Duration,
};

const IRON: &str = "fbf78a16b427b41609fd51a6480ab5c9d82ccfc61dbf41842af273efc13ae3d8";
const FORGE: &str = "abf5fb5881bcb1a10aef6df40fad687fcd507722bf4c0525285545ec8cdbd1f0";
const REGISTRIES: &str = "net/minecraftforge/registries/ForgeRegistries";
const REGISTRY_TYPE: &str = "Lnet/minecraftforge/registries/IForgeRegistry;";
const DEFERRED: &str = "net/minecraftforge/registries/DeferredRegister";
const FORGE_CONTAINER: &str = "net/minecraftforge/common/extensions/IForgeContainerType";
const CREATE: &str = "(Lnet/minecraftforge/registries/IForgeRegistry;Ljava/lang/String;)Lnet/minecraftforge/registries/DeferredRegister;";
const REGISTER: &str =
    "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/minecraftforge/fml/RegistryObject;";

fn handle(key: &str) -> Value {
    Value::Ref(Some(key.to_owned()))
}

fn is_factory(value: &Value) -> bool {
    matches!(value, Value::Host(h) if h.kind() == HostKind::Callback)
}

#[derive(Debug)]
enum Product {
    Sound(String),
    Container(Value),
}

struct Queue<'a> {
    namespace: &'a str,
    registry: &'a str,
    created: bool,
    entries: Vec<(String, Value)>,
    fields: Arc<BTreeMap<String, Value>>,
    initialized: Arc<BTreeSet<String>>,
    firing: bool,
    constructed: Option<(Value, Product)>,
}

impl<'a> Queue<'a> {
    fn new(namespace: &'a str, registry: &'a str) -> Self {
        Self {
            namespace,
            registry,
            created: false,
            entries: Vec::new(),
            fields: Arc::default(),
            initialized: Arc::default(),
            firing: false,
            constructed: None,
        }
    }

    // Consume the queue so a failed event never publishes a partial registry.
    // Only verified, non-looping lambdas from the pinned holders can reach here.
    fn fire(mut self, jar: &NativeJar) -> Result<Vec<(String, Product)>, String> {
        if !matches!(self.registry, "SOUND_EVENTS" | "CONTAINERS") {
            return Err(format!("{} requires other registries first", self.registry));
        }
        self.firing = true;
        let mut published = Vec::new();
        for (id, factory) in std::mem::take(&mut self.entries) {
            if !is_factory(&factory) {
                return Err(format!("invalid supplier for {id}"));
            }
            let object = jar
                .invoke_virtual_with_args(
                    "java/util/function/Supplier",
                    "get",
                    "()Ljava/lang/Object;",
                    factory,
                    &[],
                    &mut self,
                )
                .map_err(|e| format!("{id}: {e}"))?;
            let Some((receiver, product)) = self.constructed.take() else {
                return Err(format!("missing constructor for {id}: {object:?}"));
            };
            if receiver != object || matches!(object, Value::Ref(None) | Value::Void) {
                return Err(format!("unexpected supplier result for {id}"));
            }
            published.push((id, product));
        }
        Ok(published)
    }
}

impl Host for Queue<'_> {
    fn persistent_class_state_shared(
        &self,
    ) -> (Arc<BTreeMap<String, Value>>, Arc<BTreeSet<String>>) {
        (self.fields.clone(), self.initialized.clone())
    }
    fn store_persistent_class_state_shared(
        &mut self,
        fields: Arc<BTreeMap<String, Value>>,
        initialized: Arc<BTreeSet<String>>,
    ) -> Result<(), NativeError> {
        self.fields = fields;
        self.initialized = initialized;
        Ok(())
    }

    fn get_static(&mut self, m: &MethodRef) -> Result<Value, NativeError> {
        if m.owner == REGISTRIES && m.name == self.registry && m.descriptor == REGISTRY_TYPE {
            return Ok(handle(self.registry));
        }
        Err(NativeError::UnknownHostCall(m.clone()))
    }

    fn invoke(&mut self, m: &MethodRef, args: &[Value]) -> Result<Value, NativeError> {
        // ChaosAwakens.prefix uses Locale.ROOT and the mod namespace.
        if self.firing
            && self.registry == "SOUND_EVENTS"
            && self.namespace == "chaosawakens"
            && m.owner == "io/github/chaosawakens/ChaosAwakens"
            && m.name == "prefix"
            && m.descriptor == "(Ljava/lang/String;)Lnet/minecraft/util/ResourceLocation;"
            && let [Value::Ref(Some(path))] = args
            && !path.is_empty()
            && path
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_/.-".contains(&c))
        {
            return Ok(handle(&format!(
                "{}:{}",
                self.namespace,
                path.to_ascii_lowercase()
            )));
        }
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
        if self.firing && self.constructed.is_none() && m.name == "<init>" {
            let product = match (self.registry, m.owner.as_str(), m.descriptor.as_str(), args) {
                (
                    "SOUND_EVENTS",
                    "net/minecraft/util/SoundEvent",
                    "(Lnet/minecraft/util/ResourceLocation;)V",
                    [Value::Ref(Some(key))],
                ) => Product::Sound(key.clone()),
                (
                    "CONTAINERS",
                    "net/minecraft/inventory/container/ContainerType",
                    "(Lnet/minecraft/inventory/container/ContainerType$IFactory;)V",
                    [factory],
                ) if is_factory(factory) => Product::Container(factory.clone()),
                _ => return Err(NativeError::UnknownHostCall(m.clone())),
            };
            self.constructed = Some((this.clone(), product));
            return Ok(Value::Void);
        }
        if self.created
            && !self.firing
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

fn discover<'a>(
    archive: &mut Verified,
    namespace: &'a str,
    registry: &'a str,
    holder: &str,
    api: &mut Verified,
) -> Result<(NativeJar, Queue<'a>), String> {
    let class = archive.parsed(holder)?;
    if class.name != holder || class.method("<clinit>", "()V").is_none() {
        return Err(format!("missing holder initializer {holder}"));
    }
    let mut classes = vec![class];
    if registry == "CONTAINERS" && namespace == "chaosawakens" {
        classes.push(api.parsed(FORGE_CONTAINER)?);
    }
    let jar = NativeJar::from_classes(classes);
    let mut queue = Queue::new(namespace, registry);
    let budget = ExecutionBudget::deterministic(500_000, Duration::from_secs(3));
    jar.execute_with_budget(holder, Some("<init>"), "main", &mut queue, &budget)
        .map_err(|e| format!("{holder} after {} entries: {e}", queue.entries.len()))?;
    if queue.entries.is_empty() {
        return Err(format!("empty registration queue for {holder}"));
    }
    Ok((jar, queue))
}

fn container_ids(batch: (NativeJar, Queue<'_>)) -> Result<Vec<String>, String> {
    let (jar, queue) = batch;
    queue
        .fire(&jar)?
        .into_iter()
        .map(|(id, product)| match product {
            Product::Container(factory) if is_factory(&factory) => Ok(id),
            _ => Err(format!("expected container for {id}")),
        })
        .collect()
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
    let containers = container_ids(discover(
        &mut chests,
        "ironchest",
        "CONTAINERS",
        "com/progwml6/ironchest/common/inventory/IronChestsContainerTypes",
        &mut api,
    )?)?;
    let (_, tiles) = discover(
        &mut chests,
        "ironchest",
        "TILE_ENTITIES",
        "com/progwml6/ironchest/common/block/tileentity/IronChestsTileEntityTypes",
        &mut api,
    )?;
    let tiles: Vec<_> = tiles.entries.into_iter().map(|(id, _)| id).collect();
    let machines = container_ids(discover(
        &mut ca,
        "chaosawakens",
        "CONTAINERS",
        "io/github/chaosawakens/common/registry/CAContainerTypes",
        &mut api,
    )?)?;
    let (jar, sounds) = discover(
        &mut ca,
        "chaosawakens",
        "SOUND_EVENTS",
        "io/github/chaosawakens/common/registry/CASoundEvents",
        &mut api,
    )?;
    let sounds: Vec<_> = sounds
        .fire(&jar)?
        .into_iter()
        .map(|(id, product)| match product {
            Product::Sound(key) => Ok((id, key)),
            _ => Err("expected sound event".to_string()),
        })
        .collect::<Result<_, _>>()?;
    let (sounds, keys): (Vec<_>, Vec<_>) = sounds.into_iter().unzip();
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
        "status":"partial_registry_events","supplier_invocations":containers.len()+machines.len()+sounds.len(),
        "pending":{"ironchest_tile_entities":tiles.len()},
        "ironchest":{"sha256":IRON,"containers":containers,"tile_entities":tiles},
        "chaosawakens":{"sha256":MOD_HASH,"containers":machines,"sound_events":sounds,"sound_locations":keys}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_constructor_is_only_accepted_once_in_the_sound_event() {
        let mut q = Queue::new("chaosawakens", "SOUND_EVENTS");
        let method = MethodRef {
            owner: "net/minecraft/util/SoundEvent".into(),
            name: "<init>".into(),
            descriptor: "(Lnet/minecraft/util/ResourceLocation;)V".into(),
        };
        let this = handle("object");
        let args = [handle("chaosawakens:entity.robo.shoot")];
        assert!(q.invoke_instance(&method, &this, &args).is_err());
        q.firing = true;
        q.invoke_instance(&method, &this, &args).unwrap();
        assert!(q.invoke_instance(&method, &this, &args).is_err());
        let mut wrong = Queue::new("chaosawakens", "CONTAINERS");
        wrong.firing = true;
        assert!(wrong.invoke_instance(&method, &this, &args).is_err());
    }

    #[test]
    fn reject_unresolved_blocks_before_tile_entity_construction() {
        let q = Queue::new("ironchest", "TILE_ENTITIES");
        assert!(q.fire(&NativeJar::from_classes([])).is_err());
    }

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
