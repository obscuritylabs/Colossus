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
  workspaceOnlyAvailable = true,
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
  let effective = profile;
  if (modelToolCalls && profile.modelOverrideInterfaces?.length) {
    const allowed = profile.modelOverrideInterfaces;
    const restricted = ["direct", "hybrid", "code_only"].some(
      (value) => !allowed.includes(value),
    );
    effective = {
      role: profile.role,
      defaultInterface: profile.defaultInterface,
      allowedInterfaces: allowed,
      modelOverrideInterfaces: allowed,
      ...(restricted
        ? { unavailableReason: "The operator has restricted tool interfaces." }
        : {}),
    };
  }
  if (
    workspaceOnlyAvailable ||
    !effective.allowedInterfaces.includes("workspace_only")
  ) {
    return effective;
  }
  return {
    ...effective,
    allowedInterfaces: effective.allowedInterfaces.filter(
      (value) => value !== "workspace_only",
    ),
    unavailableReason:
      "Workspace-only is available for Execute runs without a Goal strategy.",
  };
}
