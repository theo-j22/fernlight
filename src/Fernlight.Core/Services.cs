using System.Net;
using System.Net.Http.Headers;
using System.Text.Json;

namespace Fernlight.Core;

/// <summary>A source cannot be played or saved, with a reason to show to the user.</summary>
public class SourceException(string message) : Exception(message);

/// <summary>A connected service refused, failed or could not be reached.</summary>
public sealed class ServiceException(string message, bool temporary = false) : SourceException(message)
{
    /// <summary>It may well work a little later.</summary>
    public bool IsTemporary => temporary;
}

/// <summary>Requests to connected services. Messages never contain the address, because it can hold a key.</summary>
internal static class ServiceHttp
{
    private const int MaxBytes = 32 * 1024 * 1024;
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(20);

    /// <summary>Returns the status and the answer. An empty or unreadable answer has the kind Undefined.</summary>
    public static async Task<(HttpStatusCode Status, JsonElement Body)> SendAsync(HttpClient http, string service, HttpRequestMessage request, CancellationToken ct)
    {
        using var _ = request;
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(Limit);
        try
        {
            request.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));
            using var response = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, limit.Token).ConfigureAwait(false);
            if (response.Content.Headers.ContentLength > MaxBytes) throw new ServiceException($"{service} sent too much.");
            var bytes = await response.Content.ReadAsByteArrayAsync(limit.Token).ConfigureAwait(false);
            JsonElement body = default;
            try
            {
                using var document = JsonDocument.Parse(bytes);
                body = document.RootElement.Clone();
            }
            catch (JsonException) { }
            return (response.StatusCode, body);
        }
        catch (HttpRequestException) { throw new ServiceException($"{service} could not be reached.", temporary: true); }
        catch (IOException) { throw new ServiceException($"The connection to {service} was lost.", temporary: true); }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested) { throw new ServiceException($"{service} took too long to answer.", temporary: true); }
    }

    /// <summary>For requests where anything but success is a failure.</summary>
    public static async Task<JsonElement> ReadAsync(HttpClient http, string service, HttpRequestMessage request, CancellationToken ct)
    {
        var (status, body) = await SendAsync(http, service, request, ct).ConfigureAwait(false);
        Check(service, status);
        return body;
    }

    public static void Check(string service, HttpStatusCode status)
    {
        if ((int)status is >= 200 and < 300) return;
        throw new ServiceException(status is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden
            ? $"{service} did not accept your sign-in. Check it on the Account page." : $"{service} answered with error {(int)status}.", temporary: status == HttpStatusCode.TooManyRequests || (int)status >= 500);
    }

    // Reading answers whose fields may be missing or of another kind.

    public static JsonElement At(this JsonElement json, string name) =>
        json.ValueKind == JsonValueKind.Object && json.TryGetProperty(name, out var value) ? value : default;

    public static string? Text(this JsonElement json, string name) => json.At(name) switch
    {
        { ValueKind: JsonValueKind.String } text => text.GetString() is { Length: > 0 } some ? some : null,
        { ValueKind: JsonValueKind.Number } number => number.GetRawText(),
        _ => null,
    };

    public static double? Number(this JsonElement json, string name) =>
        json.At(name) is { ValueKind: JsonValueKind.Number } number && number.TryGetDouble(out var value) ? value : null;

    public static bool Is(this JsonElement json, string name) => json.At(name).ValueKind == JsonValueKind.True;

    public static IEnumerable<JsonElement> List(this JsonElement json, string name) =>
        json.At(name) is { ValueKind: JsonValueKind.Array } list ? list.EnumerateArray() : [];
}
