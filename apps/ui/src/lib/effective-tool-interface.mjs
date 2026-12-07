/** The server releases the role's authority ceiling; a model choice can only use that ceiling. */
export function canUseToolInterface(profile, selected) {
  if (!profile) return !selected;
  return profile.allowedInterfaces.includes(
    selected || profile.defaultInterface,
  );
}

export function effectiveToolInterfaceProfile(
  profile,
  modelToolCalls,
  codeModeAvailable = true,
) {
  if (!profile) return undefined;
  if (modelToolCalls === false || !codeModeAvailable) {
    return {
      ...profile,
      allowedInterfaces: profile.allowedInterfaces.filter(
        (value) => value === "direct",
      ),
      unavailableReason: !codeModeAvailable
        ? profile.unavailableReason ||
          "Code execution is unavailable on this connection."
        : "The selected model cannot call tools.",
    };
  }
  if (modelToolCalls && profile.modelOverrideInterfaces?.length) {
    return {
      role: profile.role,
      defaultInterface: profile.defaultInterface,
      allowedInterfaces: profile.modelOverrideInterfaces,
      modelOverrideInterfaces: profile.modelOverrideInterfaces,
      ...(profile.modelOverrideInterfaces.length < 3
        ? { unavailableReason: "The operator has restricted tool interfaces." }
        : {}),
    };
  }
  return profile;
}
