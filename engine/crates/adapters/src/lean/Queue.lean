import Std

def enqueueSize (capacity size : Nat) : Nat :=
  if size < capacity then size + 1 else size
