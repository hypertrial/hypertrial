import Lean
open Lean

def getList (j : Json) (key : String) : IO (Array String) :=
  match j.getObjValAs? (Array String) key with
  | .ok v => pure v
  | .error _ => throw (IO.userError "invalid policy")

def output (s : String) : IO Unit := IO.println (Json.mkObj [("status", s), ("detail", if s == "accepted" then "source policy passed" else if s == "rejected" then "source policy rejected" else "source parser unavailable")]).compress
partial def hasTokens (s : Syntax) : Bool :=
  match s with
  | .atom .. | .ident .. => true
  | .node _ _ args => args.any hasTokens
  | .missing => false

-- This is an allowlist of parser node kinds used by the reviewed pilot fragment.
def allowedKinds : Array String := #[
  "null", "choice", "fieldIdx", "hygieneInfo", "num", "term!_", "termIfThenElse",
  "term[_]", "term_!=_", "term_&&_", "term_*_", "term_++_", "term_+_", "term_<_", "term_==_", "term_=_", "term_>_", "term_||_", "term_×_", "term_∧_", "term_≤_", "term_≥_", "term{}",
  "Lean.Parser.Command.ctor", "Lean.Parser.Command.declId", "Lean.Parser.Command.declModifiers", "Lean.Parser.Command.declSig", "Lean.Parser.Command.declValEqns", "Lean.Parser.Command.declValSimple", "Lean.Parser.Command.declaration", "Lean.Parser.Command.definition", "Lean.Parser.Command.derivingClass", "Lean.Parser.Command.inductive", "Lean.Parser.Command.optDeclSig", "Lean.Parser.Command.optDeriving", "Lean.Parser.Command.structFields", "Lean.Parser.Command.structSimpleBinder", "Lean.Parser.Command.structure", "Lean.Parser.Command.structureTk", "Lean.Parser.Command.theorem", "Lean.Parser.Termination.suffix",
  "Lean.Parser.Term.app", "Lean.Parser.Term.arrow", "Lean.Parser.Term.basicFun", "Lean.Parser.Term.binderDefault", "Lean.Parser.Term.depArrow", "Lean.Parser.Term.dotIdent", "Lean.Parser.Term.explicitBinder", "Lean.Parser.Term.forall", "Lean.Parser.Term.fun", "Lean.Parser.Term.hole", "Lean.Parser.Term.hygienicLParen", "Lean.Parser.Term.implicitBinder", "Lean.Parser.Term.let", "Lean.Parser.Term.letConfig", "Lean.Parser.Term.letDecl", "Lean.Parser.Term.letId", "Lean.Parser.Term.letIdDecl", "Lean.Parser.Term.match", "Lean.Parser.Term.matchAlt", "Lean.Parser.Term.matchAlts", "Lean.Parser.Term.matchAltsWhereDecls", "Lean.Parser.Term.matchDiscr", "Lean.Parser.Term.optEllipsis", "Lean.Parser.Term.paren", "Lean.Parser.Term.proj", "Lean.Parser.Term.prop", "Lean.Parser.Term.structInst", "Lean.Parser.Term.structInstField", "Lean.Parser.Term.structInstFieldDef", "Lean.Parser.Term.structInstFields", "Lean.Parser.Term.structInstLVal", "Lean.Parser.Term.tuple", "Lean.Parser.Term.typeAscription", "Lean.Parser.Term.typeSpec"]

partial def safeSyntax (s : Syntax) (pattern : Bool := false) : Bool :=
  match s with
  | .missing | .atom .. | .ident .. => true
  | .node _ k args => Id.run do
    let kind := k.toString false
    if !allowedKinds.contains kind then return false
    if kind == "Lean.Parser.Command.declModifiers" && args.any hasTokens then return false
    if kind == "Lean.Parser.Command.derivingClass" then
      if args.size != 2 || hasTokens args[0]! || !args[1]!.isIdent || !#["Repr", "BEq", "DecidableEq"].contains args[1]!.getId.toString then return false
    if kind == "Lean.Parser.Term.hole" && !pattern then return false
    for i in [:args.size] do
      let inPattern := (pattern && kind == "null") || (kind == "Lean.Parser.Term.matchAlt" && i == 1)
      if !safeSyntax args[i]! inPattern then return false
    return true

partial def atoms (s : Syntax) : List String :=
  match s with
  | .atom _ a => [a]
  | .ident .. => ["IDENT"]
  | .node _ _ xs => xs.toList.flatMap atoms
  | .missing => []

-- Submission policy: allowed top-level command kinds; `in` and `mutual` members are checked recursively.
def submissionKinds : Array String := #["Lean.Parser.Command.declaration", "Lean.Parser.Command.namespace", "Lean.Parser.Command.section", "Lean.Parser.Command.end", "Lean.Parser.Command.open", "Lean.Parser.Command.universe", "Lean.Parser.Command.variable", "Lean.Parser.Command.mutual", "Lean.Parser.Command.set_option"]
def screenedAtoms : Array String := #["unsafe", "run_tac", "by_elab", "include_str", "bv_check", "native_decide", "bv_decide", "bv_decide?"]
def submissionOptions : Array String := #["maxHeartbeats", "maxRecDepth"]
def submissionAttributes : Array String := #["simp", "reducible", "irreducible"]

def isAtomText (s : Syntax) (text : String) : Bool :=
  match s with
  | .atom _ a => a == text
  | _ => false

-- First atom or identifier below a node, such as the attribute name in `@[local simp]`.
partial def headText (s : Syntax) : String :=
  match s with
  | .atom _ a => a
  | .ident _ _ n _ => n.toString
  | .node _ _ args => if args.isEmpty then "" else headText args[0]!
  | .missing => ""

partial def commandAllowed (s : Syntax) : Bool :=
  match s with
  | .node _ k args =>
    let kind := k.toString false
    if kind == "Lean.Parser.Command.in" then args.size == 3 && commandAllowed args[0]! && commandAllowed args[2]!
    else if kind == "Lean.Parser.Command.mutual" then args.size == 3 && args[1]!.getArgs.all commandAllowed
    else submissionKinds.contains kind
  | _ => false

-- Screens every node below an allowed command, doc comments included, so nothing is exempt.
-- A doc comment whose whole body is one screened word, such as `/-- unsafe -/`, is rejected.
partial def submissionSafe (s : Syntax) : Bool :=
  match s with
  | .atom _ a => !screenedAtoms.contains a
  | .ident .. | .missing => true
  | .node _ k args => Id.run do
    let kind := k.toString false
    if kind == "Lean.Parser.Term.attrInstance" && (args.size != 2 || !submissionAttributes.contains (headText args[1]!)) then return false
    if args.size >= 2 && isAtomText args[0]! "set_option" && !(args[1]!.isIdent && submissionOptions.contains args[1]!.getId.toString) then return false
    for arg in args do
      if !submissionSafe arg then return false
    return true

unsafe def main (args : List String) : IO UInt32 := do
  try
    let [path, policyPath, mode] := args | throw (IO.userError "args")
    unless mode == "approved" || mode == "submission" do throw (IO.userError "mode")
    let .ok policy := Json.parse (← IO.FS.readFile policyPath) | throw (IO.userError "policy")
    let imports ← getList policy "allowed_imports"
    let theorems ← getList policy "theorems"
    unless imports.all (fun name => name == "Init" || name.startsWith "Init." || name == "Std" || name.startsWith "Std." || name == "Lean" || name.startsWith "Lean.") do throw (IO.userError "policy")
    let .ok (selected : String) := policy.getObjValAs? String "theorem" | throw (IO.userError "policy")
    if selected.isEmpty || theorems.size != (Std.HashSet.ofArray theorems).size then throw (IO.userError "policy")
    initSearchPath (← findSysroot)
    enableInitializersExecution
    let env ← importModules #[{module := `Lean}] {} (loadExts := true)
    let source ← IO.FS.readFile path
    let ctx := Parser.mkInputContext source path
    let (header, initialPs, initialMsgs) ← Parser.parseHeader ctx
    let mut ps := initialPs
    let mut msgs := initialMsgs
    if msgs.hasErrors then output "rejected"; return 1
    let h := header.raw
    if hasTokens h[0] || hasTokens h[1] then output "rejected"; return 1
    for imp in h[2].getArgs do
      let a := imp.getArgs
      if a.size != 6 || hasTokens a[0]! || hasTokens a[1]! || hasTokens a[3]! || hasTokens a[5]! || !a[4]!.isIdent || !imports.contains a[4]!.getId.toString then
        output "rejected"; return 1
    if mode == "submission" then
      repeat
        let (cmd, next, messages) := Parser.parseCommand ctx {env := env, options := {}} ps msgs
        ps := next; msgs := messages
        if msgs.hasErrors then output "rejected"; return 1
        if cmd.isOfKind ``Parser.Command.eoi then break
        if !(commandAllowed cmd && submissionSafe cmd) then output "rejected"; return 1
      output "accepted"; return 0
    let mut ns : List String := []
    let mut found : Array String := #[]
    repeat
      let (cmd, next, messages) := Parser.parseCommand ctx {env := env, options := {}} ps msgs
      ps := next; msgs := messages
      if msgs.hasErrors then output "rejected"; return 1
      if cmd.isOfKind ``Parser.Command.eoi then break
      if cmd.isOfKind ``Parser.Command.namespace then
        let name := cmd[1].getId.toString
        ns := ns ++ [name]
      else if cmd.isOfKind ``Parser.Command.end then
        if ns.isEmpty || cmd[1].getArgs.size != 2 || !cmd[1][0].isIdent || hasTokens cmd[1][1] || cmd[1][0].getId.toString != ns.getLast! then output "rejected"; return 1
        ns := ns.dropLast
      else if cmd.isOfKind ``Parser.Command.declaration then
        let decl := cmd[1]
        if decl.isOfKind ``Parser.Command.theorem then
          let full := String.intercalate "." (ns ++ [decl[1][0].getId.toString])
          if (!theorems.isEmpty && !theorems.contains full) || found.contains full || !safeSyntax cmd[0] || !safeSyntax decl[1] || !safeSyntax decl[2] || atoms decl[3] != [":=", "by", "sorry"] then output "rejected"; return 1
          found := found.push full
        else if !(decl.isOfKind ``Parser.Command.definition || decl.isOfKind ``Parser.Command.inductive || decl.isOfKind ``Parser.Command.structure) || !safeSyntax cmd then
          output "rejected"; return 1
      else
        output "rejected"; return 1
    if !ns.isEmpty || !found.contains selected || (!theorems.isEmpty && (found.size != theorems.size || theorems.any (!found.contains ·))) then output "rejected"; return 1
    output "accepted"; return 0
  catch _ => output "incomplete"; return 2
