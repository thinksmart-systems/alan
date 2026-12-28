import CryptoKit
// Provisioning and entitlement checks for the local OTA build only.
import Foundation

typealias Dict = [String: Any]
struct Failure: Error {
  let message: String
  init(_ message: String) { self.message = message }
}
func security(_ args: [String]) throws -> Data {
  let process = Process()
  let pipe = Pipe()
  process.executableURL = URL(fileURLWithPath: "/usr/bin/env")
  process.arguments = ["security"] + args
  process.standardOutput = pipe
  process.standardError = FileHandle.nullDevice
  try process.run()
  let output = pipe.fileHandleForReading.readDataToEndOfFile()
  process.waitUntilExit()
  guard process.terminationStatus == 0 else { throw Failure("security command failed") }
  return output
}
func identities(_ requested: String) throws -> [(Int, String)] {
  let text = String(
    decoding: try security(["find-identity", "-v", "-p", "codesigning"]), as: UTF8.self)
  return text.split(separator: "\n").compactMap { line in
    let fields = line.split(separator: "\"", omittingEmptySubsequences: false)
    guard fields.count >= 3, let sha = fields[0].split(separator: " ").last,
      sha.count == 40, sha.allSatisfy({ $0.isHexDigit }),
      requested.isEmpty || requested.uppercased() == sha || requested == fields[1]
    else { return nil }
    return (
      fields[1].contains("Distribution") ? 2 : fields[1].contains("Development") ? 1 : 0,
      String(sha)
    )
  }.sorted { $0 > $1 }
}
struct Match {
  let exact: Bool, created: Date, file: String, team: String, identity: String, entitlements: Dict
}
func check(_ file: String, _ bundle: String, _ team: String, _ aps: String, _ ids: [(Int, String)])
  throws -> Match
{
  let raw = try security(["cms", "-D", "-i", file])
  guard let data = try PropertyListSerialization.propertyList(from: raw, format: nil) as? Dict,
    (data["Platform"] as? [String] ?? ["iOS"]).contains("iOS")
  else { throw Failure("provisioning profile does not target iOS") }
  guard
    !(data["ProvisionedDevices"] as? [String] ?? []).isEmpty
      || data["ProvisionsAllDevices"] as? Bool == true
  else { throw Failure("App Store / non-OTA profile") }
  guard (data["ExpirationDate"] as? Date ?? .distantFuture) > Date() else {
    throw Failure("provisioning profile is expired")
  }
  var ent = data["Entitlements"] as? Dict ?? [:]
  guard aps.isEmpty || ent["aps-environment"] as? String == aps else {
    throw Failure("provisioning profile must grant aps-environment=\(aps)")
  }
  let app = (ent["application-identifier"] as? String ?? "").split(separator: ".", maxSplits: 1)
    .map(String.init)
  guard app.count == 2 else { throw Failure("missing application-identifier") }
  let prefix = app[0]
  let pattern = app[1]
  guard team.isEmpty || team == prefix || (data["TeamIdentifier"] as? [String] ?? []).contains(team)
  else { throw Failure("team identifier mismatch") }
  guard
    pattern == bundle || pattern == "*"
      || (pattern.hasSuffix(".*") && bundle.hasPrefix(pattern.dropLast()))
  else { throw Failure("bundle-id does not match profile") }
  let certs = Set(
    (data["DeveloperCertificates"] as? [Data] ?? []).map {
      Insecure.SHA1.hash(data: $0).map { String(format: "%02X", $0) }.joined()
    })
  guard let identity = ids.first(where: { certs.contains($0.1) }) else {
    throw Failure("no local codesigning identity matches profile DeveloperCertificates")
  }
  let id = prefix + "." + bundle
  ent["application-identifier"] = id
  if let groups = ent["keychain-access-groups"] as? [String] {
    ent["keychain-access-groups"] = groups.map {
      $0.hasPrefix(prefix + ".") && $0.hasSuffix(".*") && id.hasPrefix($0.dropLast()) ? id : $0
    }
  }
  return Match(
    exact: pattern == bundle, created: data["CreationDate"] as? Date ?? .distantPast, file: file,
    team: prefix, identity: identity.1, entitlements: ent)
}
do {
  let args = CommandLine.arguments
  if args.count == 6 && args[1] == "discover" {
    let ids = try identities(args[4])
    var hits: [Match] = []
    for root in ["Developer/Xcode/UserData", "MobileDevice"] {
      let base =
        (ProcessInfo.processInfo.environment["HOME"] ?? NSHomeDirectory()) + "/Library/" + root
        + "/Provisioning Profiles/"
      for file in (try? FileManager.default.contentsOfDirectory(atPath: base)) ?? []
      where file.hasSuffix(".mobileprovision") {
        if let hit = try? check(base + file, args[2], args[3], args[5], ids) { hits.append(hit) }
      }
    }
    guard
      let best = hits.max(by: { ($0.exact ? 1 : 0, $0.created) < ($1.exact ? 1 : 0, $1.created) })
    else { exit(1) }
    print(best.file + "\t" + best.team)
  } else if args.count == 8 && args[1] == "prepare" {
    let hit = try check(args[2], args[3], args[4], args[7], identities(args[5]))
    try PropertyListSerialization.data(fromPropertyList: hit.entitlements, format: .xml, options: 0)
      .write(to: URL(fileURLWithPath: args[6]), options: .atomic)
    print(hit.identity)
  } else {
    throw Failure("invalid arguments")
  }
} catch {
  FileHandle.standardError.write(
    Data(((error as? Failure)?.message ?? "profile validation failed").utf8))
  exit(1)
}
