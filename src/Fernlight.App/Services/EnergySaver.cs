using System.Runtime.InteropServices;
using Windows.System.Power;

namespace Fernlight.App.Services;

internal static class EnergySaver
{
    /// <summary>Whether Windows is saving energy, which is a reason to leave out what is only nice to have.</summary>
    public static bool IsOn
    {
        get
        {
            try { return PowerManager.EnergySaverStatus == EnergySaverStatus.On; }
            catch (COMException) { return false; }
        }
    }
}
