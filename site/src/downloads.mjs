const repo = "ehynds2077/forkyard-ai";
const releases = `https://github.com/${repo}/releases`;

// A tag can exist for some time before the desktop builds are available.
export function installerLinks({ tag_name: tag, assets }) {
  if (!/^v\d+\.\d+\.\d+$/.test(tag)) throw new Error("Unexpected release tag");
  const version = tag.slice(1);
  function installer(suffix) {
    const name = `Forkyard-${version}-${suffix}`;
    if (!assets.some(asset => asset.name === name && asset.state === "uploaded")) {
      throw new Error(`Missing installer ${name}`);
    }
    return `${releases}/download/${tag}/${name}`;
  }
  return { mac: installer("macos.dmg"), windows: installer("windows-x64.zip"), version };
}

export async function downloads(metadata = process.env.INSTALLER_METADATA) {
  try {
    if (metadata) return installerLinks(JSON.parse(metadata));
    const response = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, {
      signal: AbortSignal.timeout(8000),
    });
    if (!response.ok) throw new Error(`GitHub returned ${response.status}`);
    return installerLinks(await response.json());
  } catch (error) {
    console.warn("Using the GitHub downloads page.", error.message);
    return { mac: `${releases}/latest`, windows: `${releases}/latest`, version: null };
  }
}
