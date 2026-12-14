// Send a command to a running Tourbillon.app: swiftc scripts/tbcmd.swift -o /tmp/tbcmd; /tmp/tbcmd "show:slack"
import Foundation
let c = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "show"
DistributedNotificationCenter.default().postNotificationName(Notification.Name("com.wabarurse.tourbillon.command"), object: c, userInfo: nil, deliverImmediately: true)
RunLoop.current.run(until: Date().addingTimeInterval(0.2))
