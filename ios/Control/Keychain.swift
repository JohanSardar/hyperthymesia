import Foundation
import Security

/// One value in the Keychain, shared by the app and its notification extension.
struct KeychainItem<Value: Codable> {
  let account: String
  private var key: [String: Any] {
    [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: "Hyperthymesia", kSecAttrAccount as String: account,
    ]
  }

  func read() throws -> Value? {
    var result: CFTypeRef?
    let status = SecItemCopyMatching(
      key.merging([kSecReturnData as String: true]) { _, new in new } as CFDictionary, &result)
    if status == errSecItemNotFound { return nil }
    guard status == errSecSuccess, let data = result as? Data else {
      throw JournalError.invalid("Unlock your phone to load the paired Mac.")
    }
    return try JSONDecoder().decode(Value.self, from: data)
  }
  func save(_ value: Value?) throws {
    let status: OSStatus
    if let value {
      let values: [String: Any] = [
        kSecValueData as String: try JSONEncoder().encode(value),
        kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
      ]
      let result = SecItemUpdate(key as CFDictionary, values as CFDictionary)
      status =
        result == errSecItemNotFound
        ? SecItemAdd(key.merging(values) { _, new in new } as CFDictionary, nil) : result
    } else {
      status = SecItemDelete(key as CFDictionary)
      if status == errSecItemNotFound { return }
    }
    guard status == errSecSuccess else {
      throw JournalError.invalid("Could not save to Keychain (\(status)).")
    }
  }
}

extension KeychainItem where Value == Connection {
  static let connection = Self(account: "paired-mac")
}
