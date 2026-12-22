using System.Security.Cryptography;
using System.Text.Json;
using System.Text.Json.Serialization.Metadata;
using Fernlight.Core;

namespace Fernlight.App.Services;

/// <summary>Stores something encrypted with a key that only the current Windows user has.</summary>
internal sealed class Vault<T>(string path, JsonTypeInfo<T> type) : IVault<T> where T : class
{
    public T? Load()
    {
        try
        {
            if (!File.Exists(path)) return null;
            return JsonSerializer.Deserialize(ProtectedData.Unprotect(File.ReadAllBytes(path), null, DataProtectionScope.CurrentUser), type);
        }
        catch (Exception e) when (e is CryptographicException or JsonException or IOException)
        {
            // Copied from another PC or damaged. The user signs in again.
            Log.Write(e);
            return null;
        }
    }

    public void Save(T? value)
    {
        if (value is null)
        {
            File.Delete(path);
            return;
        }
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllBytes(path + ".tmp", ProtectedData.Protect(JsonSerializer.SerializeToUtf8Bytes(value, type), null, DataProtectionScope.CurrentUser));
        File.Move(path + ".tmp", path, overwrite: true);
    }
}
