using System.Runtime.CompilerServices;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;

namespace Fernlight.App.Services;

/// <summary>Shows the hand pointer over everything that can be clicked.</summary>
internal static class HandPointer
{
    private static readonly InputCursor Hand = InputSystemCursor.Create(InputSystemCursorShape.Hand);
    private static UIElement? _last;

    public static void Attach(UIElement root) =>
        root.AddHandler(UIElement.PointerMovedEvent, new PointerEventHandler(Root_PointerMoved), handledEventsToo: true);

    /// <summary>Gives an element that resizes something the matching pointer.</summary>
    public static void SetShape(UIElement element, InputSystemCursorShape shape) => SetCursor(element, InputSystemCursor.Create(shape));

    private static void Root_PointerMoved(object sender, PointerRoutedEventArgs e)
    {
        for (var at = e.OriginalSource as DependencyObject; at is not null; at = VisualTreeHelper.GetParent(at))
        {
            // Repeat buttons are the ends of scroll bars.
            if (at is RepeatButton) return;
            if (at is not (ButtonBase or ComboBox or ToggleSwitch or NavigationViewItem)) continue;
            var target = (UIElement)at;
            if (!ReferenceEquals(target, _last)) SetCursor(_last = target, Hand);
            return;
        }
    }

    // WinUI only lets a control set its own pointer. This reaches the setter without a subclass of every control.
    [UnsafeAccessor(UnsafeAccessorKind.Method, Name = "set_ProtectedCursor")]
    private static extern void SetCursor(UIElement element, InputCursor cursor);
}
