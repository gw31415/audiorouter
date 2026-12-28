# Device visibility

AudioRouter uses HAL for Core Audio device discovery and visibility. CLAP audio ports describe the processing instance. Changing device visibility leaves the CLAP port configuration, state and processing latency intact.

Koe and AppCapture advertise the device-scoped custom property `apv1` in the HAL custom property list. The value is a CFPropertyList containing CFData with exactly five bytes. The first four bytes are ASCII `APV1`. The final byte is 1 for published or 0 for hidden. Reject any other length, marker or value. Read and write on the control thread only. Check the device UID and owning plug-in before reading the property. The driver updates `kAudioDevicePropertyIsHidden` and notifies HAL. Keep state by UID including when a hidden device is absent from enumeration.

VirtualMix uses its existing HAL device table and hidden flag. For an internal processing output, create a hidden mono input endpoint, attach the signal, then publish. Keep the endpoint on hide to preserve references. Visibility affects enumeration. A client with the UID may still resolve the device.
