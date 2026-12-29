using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;

namespace Fernlight.App.Services;

/// <summary>The two keys at the side of many mice, which go back and forward.</summary>
internal static class MouseKeys
{
    public static void Attach(UIElement root, Action back, Action? forward = null) =>
        root.AddHandler(UIElement.PointerPressedEvent, new PointerEventHandler((_, e) =>
        {
            var action = e.GetCurrentPoint(root).Properties.PointerUpdateKind switch
            {
                PointerUpdateKind.XButton1Pressed => back,
                PointerUpdateKind.XButton2Pressed => forward,
                _ => null,
            };
            if (action is null) return;
            e.Handled = true;
            action();
        }), handledEventsToo: true);
}
