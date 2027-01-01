# GoF Design Patterns Catalog (1994)

Load this file **only after** the 3-point pattern gate in `SKILL.md` passes. Pick by the aspect that varies (GoF Table 1.2), and check **Consequences** before committing.

## Creational — decouple *what gets made* from *who uses it*

| Pattern | Varies / Intent (GoF) | Watch out (Consequences) |
|---|---|---|
| **Abstract Factory** | Families of related objects that must stay consistent (e.g., all-GTK vs. all-Qt) | Adding a new product kind requires updating every factory interface |
| **Builder** | Separate complex construction from representation so one process builds different representations (Director + Builder). *For long constructor arg lists, prefer a parameter object first.* | Extra builder classes; skip if one representation is all you have |
| **Factory Method** | Subclass decides which concrete class to instantiate | Can create parallel class hierarchies |
| **Prototype** | Specify object kinds at runtime by cloning a prototype (avoids parallel factory/product hierarchies or costly creation) | Deep vs. shallow copy traps on circular/shared references |
| **Singleton** | Ensure a class has one instance and a global access point | Hidden global state and tight testing coupling; prefer explicit DI or module scope |

## Structural — compose classes and objects into larger structures

| Pattern | Varies / Intent (GoF) | Watch out (Consequences) |
|---|---|---|
| **Adapter** | Convert an existing interface into one clients expect (your Ch. 8 third-party boundary) | Don't adapt what you already own and can refactor directly |
| **Bridge** | Decouple abstraction from implementation so both vary independently | Adds indirection; unnecessary if only one dimension varies |
| **Composite** | Compose objects into trees so clients treat leaf and branch uniformly | Can make leaf/branch type constraints too general at compile time |
| **Decorator** | Attach responsibilities to an object dynamically without subclass explosion | Many small wrapper layers make stack traces and debugging harder |
| **Facade** | Unified, simpler interface to a complex subsystem | Don't turn it into a god-object that hides needed capability |
| **Flyweight** | Share fine-grained intrinsic state across huge object counts to save memory | Adds extrinsic-state bookkeeping; only use when profiling shows memory pressure |
| **Proxy** | Placeholder controlling access (lazy load, remote, protection/permission check) | Hidden network/IO or locking cost behind a normal-looking call |

## Behavioral — assign responsibilities and algorithms

| Pattern | Varies / Intent (GoF) | Watch out (Consequences) |
|---|---|---|
| **Chain of Responsibility** | Pass a request along a chain of handlers so sender is decoupled from receiver | Unhandled requests can silently fall off the end if no default handler exists |
| **Command** | Encapsulate a request as an object (queue, log, undo/redo, schedule) | Class proliferation; in FP/TS/Python/Go, a closure often suffices |
| **Interpreter** | Represent and evaluate a small language with a simple, stable grammar | Scales poorly for complex grammars; use a proper parser instead |
| **Iterator** | Access aggregate elements sequentially without exposing internals | Prefer built-in language iterators/generators first |
| **Mediator** | Centralize complex N-to-N communication protocols between colleague objects | The mediator itself can become a monolith if overloaded |
| **Memento** | Capture and restore an object's internal state without violating encapsulation | Large snapshots can be memory-heavy |
| **Observer** | One-to-many dependency so dependents auto-update on state change | Memory leaks from forgotten unsubscribes and unpredictable cascade order |
| **State** | Alter behavior when internal state changes; replaces large state conditionals | Overkill for 2–3 simple states with no transitions |
| **Strategy** | Encapsulate interchangeable algorithms behind a common interface | Clients must understand strategy differences; in modern languages, pass a function |
| **Template Method** | Define an algorithm skeleton in a base class; subclasses fill invariant steps | Inheritance coupling; composition + Strategy is often looser |
| **Visitor** | Add new operations to a stable object structure without changing element classes | Adding a new element class requires updating every Visitor |

## Smell → Pattern Lookup

- Big `switch`/`if-else` on type or status → **Strategy**, **State**, or polymorphism (Clean Code Ch. 3: tolerate `switch` once inside a factory/dispatch boundary)
- Constructor with 6+ arguments → **parameter object** first; **Builder** only for multi-step or multi-representation construction
- Third-party types leaking across modules → **Adapter** + **Facade**
- Subclass explosion from orthogonal combinations → **Decorator** or **Bridge**
- Manual event fan-out → **Observer**
- Undo/redo or queued operations → **Command**

## Applying a Pattern (GoF p. 41)

1. Check **Applicability** and **Consequences** — indirection always has a reading and performance cost.
2. Name participants for the domain *and* role when it clarifies intent (e.g., `TaxCalculationStrategy`).
3. Keep operations minimal; never force OOP classes where a first-class function or module idiom fits the language.
