import LeanExport.Parse
import Lake.Check.Axioms
import Lake.Check.Compare
open Lean LeanExport Lake.Check

def nameOf (s : String) : Except String Name :=
  match Syntax.decodeNameLit ("`" ++ s) with
  | some n => .ok n
  | none => .error "invalid name"

def strField (j : Lean.Json) (key : String) : IO String := do
  let .obj data := j | throw (IO.userError "invalid JSON")
  let some (.str value) := data[key]? | throw (IO.userError "missing field")
  return value

def listField (j : Lean.Json) (key : String) : IO (Array String) := do
  let .obj data := j | throw (IO.userError "invalid JSON")
  let some (.arr values) := data[key]? | throw (IO.userError "missing field")
  values.mapM fun value => match value with
    | .str s => pure s
    | _ => throw (IO.userError "invalid field")

def readExport (path : String) : IO (ExportedEnv × Array Name) := do
  let header ← IO.FS.Stream.ofHandle <$> IO.FS.Handle.mk path IO.FS.Mode.read
  let line ← header.getLine
  let .ok json := Lean.Json.parse line | throw (IO.userError "invalid metadata")
  let names ← listField json "hypertrial_roots"
  if names.isEmpty then throw (IO.userError "missing roots")
  let roots ← names.mapM fun x => match nameOf x with
    | .ok n => pure n
    | .error _ => throw (IO.userError "invalid root")
  if roots.size != (Std.HashSet.ofArray roots).size then throw (IO.userError "duplicate roots")
  let stream ← IO.FS.Stream.ofHandle <$> IO.FS.Handle.mk path IO.FS.Mode.read
  let result ← parseStream stream
  return (result, roots)

def refs (info : ConstantInfo) : Array Name :=
  (runForUsedConsts info fun n => modify (fun (a : Array Name) => a.push n) : StateM (Array Name) Unit).run #[] |>.2

partial def auditFrom (env : ExportedEnv) (roots : Array Name) (legal : Array Name) : Except String Unit := do
  let mut work := roots
  let mut seen : Std.HashSet Name := {}
  while !work.isEmpty do
    let name := work.back!
    work := work.pop
    if !seen.contains name then
      seen := seen.insert name
      let some info := env.constMap[name]? | throw "missing dependency"
      if let .axiomInfo val := info then
        unless legal.contains val.name do throw "forbidden axiom"
      work := work ++ refs info

def auditModule (env : ExportedEnv) (roots : Array Name) (targets : Array Name) (legal : Array Name) (allowedHoles : Array Name) : Except String Unit := do
  for t in targets do
    unless roots.contains t do throw "missing target"
    let some (.thmInfo _) := env.constMap[t]? | throw "target is not theorem"
  for root in roots do
    let some info := env.constMap[root]? | throw "missing root"
    if let .axiomInfo _ := info then throw "local axiom"
    if info.isUnsafe then throw "unsafe root"
    let permitted := if let .thmInfo _ := info then
      if allowedHoles.contains root then legal.push ``sorryAx else legal
    else legal
    auditFrom env #[root] permitted

def isErr {α : Type} (result : Except String α) : Bool :=
  match result with
  | .error _ => true
  | .ok _ => false

def main (args : List String) : IO UInt32 := do
  try
    let (approvedPath, solutionPath, policyPath, approvedOnly) ← match args with
      | [a, b, p] => pure (a, b, p, false)
      | [a, b, p, "approved"] => pure (a, b, p, true)
      | _ => throw (IO.userError "args")
    let .ok policy := Lean.Json.parse (← IO.FS.readFile policyPath) | throw (IO.userError "policy")
    let targetText ← strField policy "theorem"
    let targetTexts ← listField policy "theorems"
    let axiomTexts ← listField policy "permitted_axioms"
    let .ok target := nameOf targetText | throw (IO.userError "target")
    let .ok declaredTargets := targetTexts.mapM nameOf | throw (IO.userError "targets")
    let .ok legal := axiomTexts.mapM nameOf | throw (IO.userError "axioms")
    let (approved, approvedRoots) ← readExport approvedPath
    let (solution, solutionRoots) ← readExport solutionPath
    let targets : Array Name := if declaredTargets.isEmpty then approvedRoots.filter (fun (name : Name) =>
      match (approved.constMap[name]? : Option ConstantInfo) with
      | some (ConstantInfo.thmInfo _) => isErr (auditFrom approved #[name] legal)
      | _ => false) else declaredTargets
    unless targets.contains target && targets.size == (Std.HashSet.ofArray targets).size &&
      legal.size == (Std.HashSet.ofArray legal).size && legal.all (#[``propext, ``Classical.choice, ``Quot.sound].contains ·) do throw (IO.userError "policy")
    let approvedResult := auditModule approved approvedRoots targets legal targets
    if isErr approvedResult then
      IO.println "{\"status\":\"incomplete\",\"detail\":\"approved audit failed\"}"; return 2
    if approvedOnly then
      IO.println "{\"status\":\"accepted\",\"detail\":\"audit passed\"}"; return 0
    let holes := targets.filter fun name => isErr (auditFrom approved #[name] legal)
    let solutionResult := auditModule solution solutionRoots targets legal (holes.filter (· != target))
    if isErr solutionResult then
      IO.println "{\"status\":\"rejected\",\"detail\":\"audit failed\"}"; return 1
    let primitives := #[``Nat.add, ``Nat.sub, ``Nat.mul, ``Nat.pow, ``Nat.gcd, ``Nat.div, ``Nat.mod, ``Nat.beq, ``Nat.ble, ``Nat.land, ``Nat.lor, ``Nat.xor, ``Nat.shiftLeft, ``Nat.shiftRight, ``String.ofList, ``Char.ofNat, ``List, ``eagerReduce, ``Nat, ``String, ``String.mk, ``Char, ``optParam, ``autoParam, ``semiOutParam, ``outParam]
    match compareAt approved solution (targets ++ legal) #[] primitives with
    | .ok _ =>
      match checkAxioms solution #[target] #[] legal with
      | .ok _ => IO.println "{\"status\":\"accepted\",\"detail\":\"audit passed\"}"; return 0
      | .error _ => IO.println "{\"status\":\"incomplete\",\"detail\":\"axiom audit unavailable\"}"; return 2
    | .error msg =>
      if msg.startsWith "Challenge and solution theorem statement do not match:" || msg.startsWith "Const does not match between challenge and target " || msg.startsWith "Challenge and solution constant kind don't match:" then
        IO.println "{\"status\":\"rejected\",\"detail\":\"comparison mismatch\"}"; return 1
      else
        IO.println "{\"status\":\"incomplete\",\"detail\":\"comparison unavailable\"}"; return 2
  catch _ => IO.println "{\"status\":\"incomplete\",\"detail\":\"audit unavailable\"}"; return 2
