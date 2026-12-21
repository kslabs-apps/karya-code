// winwait <seconds> <program> [args...]: starts the program, prints the ms until a window of it (or of a child) is on screen.
import Foundation
import CoreGraphics
let args = CommandLine.arguments
let limit = Double(args[1])!
let p = Process(); p.executableURL = URL(fileURLWithPath: args[2]); p.arguments = Array(args.dropFirst(3))
p.standardOutput = FileHandle.nullDevice; p.standardError = FileHandle.nullDevice
func family(_ root: Int32) -> Set<Int32> {
  let out = Pipe(); let ps = Process(); ps.executableURL = URL(fileURLWithPath: "/bin/ps"); ps.arguments = ["-axo", "pid=,ppid="]; ps.standardOutput = out
  try! ps.run(); ps.waitUntilExit()
  let rows = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8)!.split(separator: "\n").compactMap { l -> (Int32, Int32)? in let f = l.split(separator: " "); return f.count == 2 ? (Int32(f[0])!, Int32(f[1])!) : nil }
  var s: Set<Int32> = [root]; var grew = true
  while grew { grew = false; for (a, b) in rows where s.contains(b) && !s.contains(a) { s.insert(a); grew = true } }
  return s
}
let start = Date()
try! p.run()
print("pid \(p.processIdentifier)")
var fam: Set<Int32> = [p.processIdentifier]; var n = 0
while Date().timeIntervalSince(start) < limit {
  if n % 20 == 0 { fam = family(p.processIdentifier) }; n += 1
  let ws = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
  for w in ws {
    guard let pid = w[kCGWindowOwnerPID as String] as? Int32, fam.contains(pid), (w[kCGWindowLayer as String] as? Int) == 0 else { continue }
    let b = w[kCGWindowBounds as String] as! [String: Any]
    if (b["Width"] as! Double) > 100 && (b["Height"] as! Double) > 100 { print(String(format: "window %.0f ms", Date().timeIntervalSince(start) * 1000)); fflush(stdout); exit(0) }
  }
  usleep(5000)
}
print("no window"); exit(1)
