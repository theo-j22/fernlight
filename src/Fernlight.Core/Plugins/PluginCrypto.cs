using System.Security.Cryptography;

namespace Fernlight.Core;

/// <summary>The cryptography that sites ask of their visitors, in the forms that plugins ask for it.</summary>
internal static class PluginCrypto
{
    private const int MaxIterations = 2_000_000, MaxRandom = 65536;

    // Sites choose these, so the old ones have to work too.
    private static HashAlgorithmName Hash(string name) => Plain(name).Replace("HMAC", "") switch
    {
        "MD5" => HashAlgorithmName.MD5,
        "SHA1" => HashAlgorithmName.SHA1,
        "" or "SHA256" => HashAlgorithmName.SHA256,
        "SHA384" => HashAlgorithmName.SHA384,
        "SHA512" => HashAlgorithmName.SHA512,
        _ => throw new NotSupportedException($"Unsupported hash: {name}"),
    };

    private static string Plain(string name) => new([.. name.ToUpperInvariant().Where(char.IsAsciiLetterOrDigit)]);

    public static byte[] Digest(string algorithm, byte[] data) => CryptographicOperations.HashData(Hash(algorithm), data);

    public static byte[] Hmac(string algorithm, byte[] key, byte[] data) => CryptographicOperations.HmacData(Hash(algorithm), key, data);

    public static byte[] Pbkdf2(byte[] password, byte[] salt, int iterations, int bits, string algorithm)
    {
        if (iterations is < 1 or > MaxIterations || bits is < 8 or > 8192 || bits % 8 != 0) throw new ArgumentException("Unsupported PBKDF2 settings.");
        return Rfc2898DeriveBytes.Pbkdf2(password, salt, iterations, Hash(algorithm), bits / 8);
    }

    public static byte[] Aes(bool encrypt, string mode, byte[] key, byte[] iv, byte[] data)
    {
        var name = Plain(mode);
        if (name.Contains("GCM")) return Gcm(encrypt, key, iv, data);
        using var aes = System.Security.Cryptography.Aes.Create();
        aes.Key = key;
        var padding = name.Contains("NOPADDING") ? PaddingMode.None : PaddingMode.PKCS7;
        if (name.Contains("ECB")) return encrypt ? aes.EncryptEcb(data, padding) : aes.DecryptEcb(data, padding);
        return encrypt ? aes.EncryptCbc(data, iv, padding) : aes.DecryptCbc(data, iv, padding);
    }

    /// <summary>The tag follows the data, as in browsers.</summary>
    private static byte[] Gcm(bool encrypt, byte[] key, byte[] iv, byte[] data)
    {
        const int Tag = 16;
        using var gcm = new AesGcm(key, Tag);
        if (encrypt)
        {
            var sealedData = new byte[data.Length + Tag];
            gcm.Encrypt(iv, data, sealedData.AsSpan(0, data.Length), sealedData.AsSpan(data.Length));
            return sealedData;
        }
        if (data.Length < Tag) throw new ArgumentException("The data is too short.");
        var open = new byte[data.Length - Tag];
        gcm.Decrypt(iv, data.AsSpan(0, open.Length), data.AsSpan(open.Length), open);
        return open;
    }

    public static byte[] Sign(string algorithm, byte[] key, byte[] data)
    {
        var hash = SignatureHash(algorithm);
        if (algorithm.StartsWith("ECDSA", StringComparison.OrdinalIgnoreCase))
        {
            using var ec = ECDsa.Create();
            ec.ImportPkcs8PrivateKey(key, out _);
            return ec.SignData(data, hash);
        }
        using var rsa = RSA.Create();
        rsa.ImportPkcs8PrivateKey(key, out _);
        return rsa.SignData(data, hash, RSASignaturePadding.Pkcs1);
    }

    public static bool Verify(string algorithm, byte[] key, byte[] signature, byte[] data)
    {
        var hash = SignatureHash(algorithm);
        if (algorithm.StartsWith("ECDSA", StringComparison.OrdinalIgnoreCase))
        {
            using var ec = ECDsa.Create();
            ec.ImportSubjectPublicKeyInfo(key, out _);
            return ec.VerifyData(data, signature, hash);
        }
        using var rsa = RSA.Create();
        rsa.ImportSubjectPublicKeyInfo(key, out _);
        return rsa.VerifyData(data, signature, hash, RSASignaturePadding.Pkcs1);
    }

    private static HashAlgorithmName SignatureHash(string algorithm) => Hash(algorithm.Split('-')[^1] is var last && last.StartsWith("SHA", StringComparison.OrdinalIgnoreCase) ? last : "");

    public static byte[] Random(int count) => count is < 0 or > MaxRandom ? throw new ArgumentException("Too many random bytes.") : RandomNumberGenerator.GetBytes(count);

    public static byte[] FromHex(string hex) => Convert.FromHexString(hex.Length % 2 == 0 ? hex : "0" + hex);
}
