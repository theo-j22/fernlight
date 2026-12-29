using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;

namespace Fernlight.Core;

/// <summary>Reading and writing code for everything that is stored, generated when the app is built.</summary>
/// <remarks>
/// A property with a default value needs "set". With "init" the generated code writes zero or null over the default when
/// the file does not mention the property, as in a file from an older version.
/// </remarks>
[JsonSourceGenerationOptions(WriteIndented = true)]
[JsonSerializable(typeof(List<LibraryEntry>))]
[JsonSerializable(typeof(List<ProgressEntry>))]
[JsonSerializable(typeof(List<InstalledAddon>))]
[JsonSerializable(typeof(List<PendingChange>))]
[JsonSerializable(typeof(List<RememberedSource>))]
[JsonSerializable(typeof(List<Download>))]
[JsonSerializable(typeof(List<FollowedChannel>))]
[JsonSerializable(typeof(RememberedSlides))]
[JsonSerializable(typeof(AppSettings))]
[JsonSerializable(typeof(AccountSession))]
[JsonSerializable(typeof(Connections))]
[JsonSerializable(typeof(Dictionary<string, Connections>))]
[JsonSerializable(typeof(Dictionary<string, TraktLink>))]
[JsonSerializable(typeof(IReadOnlyList<MediaCollection>))]
[JsonSerializable(typeof(Dictionary<string, PluginState>))]
[JsonSerializable(typeof(Profile))]
public sealed partial class StoredJson : JsonSerializerContext
{
    public static JsonTypeInfo<T> For<T>() => (JsonTypeInfo<T>)Default.GetTypeInfo(typeof(T))!;
}

[JsonSerializable(typeof(AccountServer.Discovery))]
internal sealed partial class ServerJson : JsonSerializerContext;
