using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using AngleSharp.Dom;
using AngleSharp.Html.Parser;

namespace Fernlight.Core;

/// <summary>The web pages a plugin has open. It refers to them, and to elements in them, by name.</summary>
/// <remarks>Pages are only read as text. Nothing in them runs, and nothing they point to is loaded.</remarks>
internal sealed partial class PluginPages
{
    private const int MaxPages = 8;
    private const string Missing = "__UNDEFINED__", None = "__NONE__";
    private readonly Dictionary<string, (IDocument Page, List<string> Elements)> _pages = [];
    private readonly Dictionary<string, IElement> _elements = [];
    private readonly Queue<string> _order = new();
    private int _count;

    public string Load(string html)
    {
        var name = $"p{++_count}";
        _pages[name] = (new HtmlParser().ParseDocument(html), []);
        _order.Enqueue(name);
        if (_order.Count > MaxPages && _pages.Remove(_order.Dequeue(), out var oldest))
            foreach (var element in oldest.Elements) _elements.Remove(element);
        return name;
    }

    public string Select(string page, string selector) =>
        _pages.TryGetValue(page, out var open) ? Search(page, open.Page, selector) : "[]";

    public string Find(string page, string element, string selector) =>
        _elements.TryGetValue(element, out var parent) ? Search(page, parent, selector) : "[]";

    private string Search(string page, IParentNode within, string selector)
    {
        if (string.IsNullOrWhiteSpace(selector)) return "[]";
        List<string> names = [];
        try
        {
            foreach (var element in within.QuerySelectorAll(Quoted().Replace(selector, ":contains($1)"))) names.Add(Keep(page, element));
        }
        // An unknown selector finds nothing, which plugins are prepared for.
        catch (DomException) { }
        return JsonSerializer.Serialize(names, PluginJson.Default.ListString);
    }

    private string Keep(string page, IElement element)
    {
        var name = $"e{++_count}";
        _elements[name] = element;
        if (_pages.TryGetValue(page, out var open)) open.Elements.Add(name);
        return name;
    }

    public string TextOf(string elements) => string.Join(' ', elements.Split(',').Where(_elements.ContainsKey).Select(e => Readable(_elements[e])));

    /// <summary>What is inside an element, or the whole page if none is named.</summary>
    public string Html(string page, string element) =>
        element.Length > 0 ? _elements.GetValueOrDefault(element)?.InnerHtml ?? "" : _pages.TryGetValue(page, out var open) ? open.Page.DocumentElement.OuterHtml : "";

    public string Attribute(string element, string name) =>
        _elements.GetValueOrDefault(element)?.GetAttribute(name) is { Length: > 0 } value ? value : Missing;

    public string Next(string page, string element) => _elements.GetValueOrDefault(element)?.NextElementSibling is { } next ? Keep(page, next) : None;
    public string Previous(string page, string element) => _elements.GetValueOrDefault(element)?.PreviousElementSibling is { } previous ? Keep(page, previous) : None;

    /// <summary>The text as a reader sees it: without extra spaces, but with one between blocks.</summary>
    private static string Readable(IElement element)
    {
        var text = new StringBuilder();
        foreach (var node in element.Descendants())
        {
            if (node is IText part && node.ParentElement?.LocalName is not ("script" or "style")) text.Append(part.Data);
            else if (node is IElement inner && Blocks.Contains(inner.LocalName)) text.Append(' ');
        }
        return Spaces().Replace(text.ToString(), " ").Trim();
    }

    private static readonly HashSet<string> Blocks =
        ["address", "article", "br", "dd", "div", "dl", "dt", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "li", "main", "nav", "ol", "option", "p", "pre", "section", "table", "td", "th", "tr", "ul"];

    [GeneratedRegex(""":contains\(["']([^"']+)["']\)""")]
    private static partial Regex Quoted();

    [GeneratedRegex(@"\s+")]
    private static partial Regex Spaces();
}
