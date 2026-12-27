import LeanExport.Basic
open Lean LeanExport

def main (args : List String) : IO Unit := do
  initSearchPath (← findSysroot)
  let [mod] := args | throw (IO.userError "invalid arguments")
  let some name := Syntax.decodeNameLit ("`" ++ mod) | throw (IO.userError "invalid module")
  let env ← importModules #[{module := name}] {} (loadExts := false)
  let some index := env.getModuleIdx? name | throw (IO.userError "module not found")
  let roots := env.constants.toList.filterMap fun (n, _) => if env.getModuleIdxFor? n == some index then some n else none
  if roots.isEmpty then throw (IO.userError "module has no constants")
  let primitives := #[``Nat.add, ``Nat.sub, ``Nat.mul, ``Nat.pow, ``Nat.gcd, ``Nat.div, ``Nat.mod, ``Nat.beq, ``Nat.ble, ``Nat.land, ``Nat.lor, ``Nat.xor, ``Nat.shiftLeft, ``Nat.shiftRight, ``String.ofList, ``Char.ofNat, ``List, ``eagerReduce, ``Nat, ``String, ``String.mk, ``Char, ``optParam, ``autoParam, ``semiOutParam, ``outParam, ``propext, ``Classical.choice, ``Quot.sound, ``Quot, ``Quot.mk, ``Quot.lift, ``Quot.ind]
  M.run env do
    initState env
    IO.println (Json.mkObj [("meta", Json.mkObj [("exporter", Json.mkObj [("name", "lean4export"), ("version", "3.1.0")]), ("lean", Json.mkObj [("version", versionString), ("githash", githash)]), ("format", Json.mkObj [("version", "3.1.0")])]), ("hypertrial_roots", toJson (roots.map toString))]).compress
    for c in roots ++ primitives.toList do
      modify fun st => { st with noMDataExprs := {} }
      dumpConstant c
