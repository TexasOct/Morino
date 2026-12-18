// Embedded in the Rust binary. Imports the installed SDK without constructing a session.
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";

function packageRoot(input) {
  let directory = fs.statSync(input).isDirectory()
    ? input
    : path.dirname(fs.realpathSync(input));
  for (;;) {
    const manifest = path.join(directory, "package.json");
    if (fs.existsSync(manifest)) {
      const pkg = JSON.parse(fs.readFileSync(manifest, "utf8"));
      if (pkg.name === "@earendil-works/pi-coding-agent") return directory;
    }
    const parent = path.dirname(directory);
    if (parent === directory) break;
    directory = parent;
  }
  throw new Error(
    "Cannot locate installed Pi SDK; set MORINO_PI_SDK_PATH to its package directory",
  );
}

function managedPackageRoot(install) {
  const version = fs
    .readFileSync(path.join(install, "current-version"), "utf8")
    .replace(/\r?\n$/, "");
  if (
    !/^[A-Za-z0-9._+-]+$/.test(version) ||
    version === "." ||
    version === ".."
  ) {
    throw new Error("Invalid managed Pi current-version");
  }
  return packageRoot(
    path.join(
      install,
      "releases",
      version,
      "node_modules",
      "@earendil-works/pi-coding-agent",
    ),
  );
}

function executablePackageRoot(binary) {
  try {
    return packageRoot(binary);
  } catch {}
  const executable = fs.realpathSync(binary);
  return managedPackageRoot(
    path.resolve(path.dirname(executable), "../install"),
  );
}

function resolveSdk() {
  if (process.env.MORINO_PI_SDK_PATH)
    return packageRoot(process.env.MORINO_PI_SDK_PATH);
  if (process.env.PI_PACKAGE_DIR)
    return packageRoot(process.env.PI_PACKAGE_DIR);
  if (process.env.MORINO_PI_PATH) {
    try {
      return executablePackageRoot(process.env.MORINO_PI_PATH);
    } catch (error) {
      if (process.argv[1] === "--runtime") throw error;
    }
  }
  for (const directory of (process.env.PATH ?? "").split(path.delimiter)) {
    const binary = path.join(
      directory,
      process.platform === "win32" ? "pi.cmd" : "pi",
    );
    if (!fs.existsSync(binary)) continue;
    try {
      return executablePackageRoot(binary);
    } catch {}
  }
  if (process.env.PI_MANAGED_INSTALL_ROOT) {
    try {
      return managedPackageRoot(process.env.PI_MANAGED_INSTALL_ROOT);
    } catch {}
  }
  const require = createRequire(path.join(process.cwd(), "octarium-offline.cjs"));
  try {
    return packageRoot(require.resolve("@earendil-works/pi-coding-agent"));
  } catch {}
  try {
    return managedPackageRoot(path.join(os.homedir(), ".pi/agent/install"));
  } catch {}
  throw new Error(
    "Pi SDK is unavailable; set MORINO_PI_SDK_PATH to its installed package directory",
  );
}

function snapshot(file) {
  try {
    return JSON.parse(fs.readFileSync(file, "utf8").replace(/^\uFEFF/, ""));
  } catch (error) {
    if (error.code === "ENOENT") return {};
    throw error;
  }
}

function checkSettingsErrors(manager, settingsPaths) {
  const errors = manager.drainErrors();
  if (errors.length) {
    throw new Error(
      errors
        .map(
          ({ scope, path: file, error }) =>
            `Could not read Pi ${scope} settings (${file ?? settingsPaths[scope]}): ${error.message}`,
        )
        .join("\n"),
    );
  }
}

try {
  const root = resolveSdk();
  if (process.argv[1] === "--runtime") {
    const canonicalRoot = fs.realpathSync(root);
    if (
      process.env.MORINO_PI_PATH &&
      fs.realpathSync(executablePackageRoot(process.env.MORINO_PI_PATH)) !==
        canonicalRoot
    ) {
      throw new Error(
        "MORINO_PI_PATH and MORINO_PI_SDK_PATH select different Pi installations",
      );
    }
    const pkg = JSON.parse(
      fs.readFileSync(path.join(root, "package.json"), "utf8"),
    );
    const require = createRequire(path.join(root, "package.json"));
    const semver = require("semver");
    if (!semver.valid(pkg.version) || !semver.gt(pkg.version, "1.2.0")) {
      throw new Error(
        `Incompatible Pi version ${pkg.version}: Octarium requires SemVer strictly newer than 1.2.0`,
      );
    }
    if (
      !semver.satisfies(process.versions.node, pkg.engines?.node ?? ">=22.19.0")
    ) {
      throw new Error(
        `Node ${process.versions.node} does not satisfy Pi ${pkg.version} engines ${pkg.engines?.node}`,
      );
    }
    const dependencyRoot = (name) => {
      const directory = require.resolve
        .paths(name)
        .map((base) => path.join(base, name))
        .find((base) => fs.existsSync(path.join(base, "package.json")));
      if (!directory) throw new Error(`Pi runtime missing dependency ${name}`);
      return directory;
    };
    for (const [name, version] of Object.entries(pkg.dependencies ?? {})) {
      if (!name.startsWith("@earendil-works/")) continue;
      const actual = JSON.parse(
        fs.readFileSync(
          path.join(dependencyRoot(name), "package.json"),
          "utf8",
        ),
      );
      if (!semver.satisfies(actual.version, version)) {
        throw new Error(
          `Incompatible ${name}: expected ${version}, found ${actual.version}`,
        );
      }
    }
    const required = [
      "dist/core/session-manager.js",
      "dist/core/agent-session-services.js",
      "dist/extensions/index.js",
      "dist/core/model-runtime.js",
      "dist/core/settings-manager.js",
      "dist/core/auth-storage.js",
      "dist/core/models-store.js",
      "dist/core/model-resolver.js",
      "dist/core/project-trust.js",
      "dist/utils/paths.js",
      "dist/config.js",
    ];
    const entry = typeof pkg.bin === "string" ? pkg.bin : pkg.bin?.pi;
    if (!entry || path.isAbsolute(entry))
      throw new Error("Pi package has no relative bin.pi entrypoint");
    const entrypoint = fs.realpathSync(path.join(root, entry));
    if (!entrypoint.startsWith(canonicalRoot + path.sep))
      throw new Error("Pi entrypoint escapes package");
    for (const relative of required) {
      if (!fs.statSync(path.join(root, relative)).isFile())
        throw new Error(`Pi SDK missing ${relative}`);
    }
    const ai = dependencyRoot("@earendil-works/pi-ai");
    if (!fs.statSync(path.join(ai, "dist/models.js")).isFile())
      throw new Error("Pi AI models SDK is missing");
    // Import only SDK definitions; never construct services, sessions or extensions.
    globalThis.fetch = async () => {
      throw new Error("Network disabled during runtime probe");
    };
    const capabilities = {
      "dist/core/session-manager.js": ["migrateSessionEntries"],
      "dist/core/agent-session-services.js": ["createAgentSessionServices"],
      "dist/core/model-runtime.js": ["ModelRuntime"],
      "dist/core/settings-manager.js": ["SettingsManager"],
      "dist/core/auth-storage.js": ["AuthStorage", "ReadOnlyAuthStorage"],
      "dist/core/models-store.js": ["InMemoryCodingAgentModelsStore"],
      "dist/core/model-resolver.js": ["findInitialModel"],
      "dist/core/project-trust.js": ["resolveProjectTrusted"],
      "dist/utils/paths.js": ["canonicalizePath", "resolvePath"],
      "dist/config.js": ["getAgentDir"],
    };
    for (const [relative, names] of Object.entries(capabilities)) {
      const module = await import(
        pathToFileURL(path.join(root, relative)).href
      );
      for (const name of names) {
        if (typeof module[name] !== "function")
          throw new Error(`Pi SDK missing capability ${relative}: ${name}`);
      }
    }
    const extensions = await import(
      pathToFileURL(path.join(root, "dist/extensions/index.js")).href
    );
    if (!Array.isArray(extensions.builtInExtensions))
      throw new Error("Pi SDK missing builtInExtensions array");
    const models = await import(
      pathToFileURL(path.join(ai, "dist/models.js")).href
    );
    for (const name of ["getSupportedThinkingLevels", "clampThinkingLevel"]) {
      if (typeof models[name] !== "function")
        throw new Error(`Pi AI SDK missing capability ${name}`);
    }
    // Help is the CLI compatibility criterion; isolate config and disable compile
    // cache so probing cannot touch the user's auth/history/plugin installation.
    const probeHome = fs.mkdtempSync(
      path.join(os.tmpdir(), "octarium-cli-probe-"),
    );
    try {
      const help = spawnSync(process.execPath, [entrypoint, "--help"], {
        cwd: probeHome,
        env: {
          HOME: probeHome,
          USERPROFILE: probeHome,
          PATH: path.dirname(process.execPath),
          PI_CODING_AGENT_DIR: probeHome,
          PI_OFFLINE: "1",
          NODE_DISABLE_COMPILE_CACHE: "1",
          XDG_CACHE_HOME: probeHome,
          XDG_CONFIG_HOME: probeHome,
          XDG_DATA_HOME: probeHome,
        },
        encoding: "utf8",
        timeout: 5000,
        maxBuffer: 1024 * 1024,
      });
      if (
        help.error ||
        help.status !== 0 ||
        !/--mode[^\n]*\brpc\b/.test(help.stdout) ||
        !help.stdout.includes("--session-dir")
      ) {
        throw new Error(
          `Pi CLI lacks required RPC options (--mode rpc, --session-dir): ${help.error?.message ?? help.stderr}`,
        );
      }
    } finally {
      fs.rmSync(probeHome, { recursive: true, force: true });
    }
    const aiPkg = JSON.parse(
      fs.readFileSync(path.join(ai, "package.json"), "utf8"),
    );
    process.stdout.write(
      JSON.stringify({
        node: process.execPath,
        package: canonicalRoot,
        entrypoint,
        node_version: process.versions.node,
        pi_version: pkg.version,
        pi_ai_version: aiPkg.version,
      }),
    );
    process.exit(0);
  }
  const load = (relative) =>
    import(pathToFileURL(path.join(root, relative)).href);
  if (process.argv[1] === "--history") {
    globalThis.fetch = async () => {
      throw new Error(
        "Network requests are disabled for history normalization",
      );
    };
    const records = fs
      .readFileSync(process.argv[2], "utf8")
      .trim()
      .split("\n")
      .filter((line) => line.trim())
      .map((line) => JSON.parse(line));
    if (records[0]?.type !== "session" || records[0]?.id !== process.argv[3]) {
      throw new Error("Pi session header identity mismatch");
    }
    const { migrateSessionEntries } = await load(
      "dist/core/session-manager.js",
    );
    migrateSessionEntries(records);
    process.stdout.write(JSON.stringify({ entries: records.slice(1) }));
    process.exit(0);
  }
  // Extension factories may log while discovering models. Reserve stdout for
  // the typed result, including when an extension writes to stdout directly.
  const writeResult = process.stdout.write.bind(process.stdout);
  process.stdout.write = process.stderr.write.bind(process.stderr);
  const { createAgentSessionServices } = await load(
    "dist/core/agent-session-services.js",
  );
  const { builtInExtensions } = await load("dist/extensions/index.js");
  const { ModelRuntime } = await load("dist/core/model-runtime.js");
  const { SettingsManager } = await load("dist/core/settings-manager.js");
  const { AuthStorage, ReadOnlyAuthStorage } = await load(
    "dist/core/auth-storage.js",
  );
  const { InMemoryCodingAgentModelsStore } = await load(
    "dist/core/models-store.js",
  );
  const { findInitialModel } = await load("dist/core/model-resolver.js");
  const { resolveProjectTrusted } = await load("dist/core/project-trust.js");
  const { canonicalizePath, resolvePath } = await load("dist/utils/paths.js");
  const { getAgentDir } = await load("dist/config.js");
  const require = createRequire(path.join(root, "package.json"));
  const ai = require.resolve
    .paths("@earendil-works/pi-ai")
    .map((directory) => path.join(directory, "@earendil-works/pi-ai"))
    .find((directory) => fs.existsSync(path.join(directory, "package.json")));
  if (!ai) throw new Error("The installed Pi SDK has no pi-ai dependency");
  const { getSupportedThinkingLevels, clampThinkingLevel } = await import(
    pathToFileURL(path.join(ai, "dist/models.js")).href
  );
  const agent = getAgentDir();
  const settingsPaths = {
    global: path.join(agent, "settings.json"),
    project: path.join(process.cwd(), ".pi/settings.json"),
  };
  const manager = SettingsManager.fromStorage(
    {
      withLock(scope, fn) {
        let current;
        try {
          current = fs.readFileSync(settingsPaths[scope], "utf8");
        } catch (error) {
          if (error.code !== "ENOENT") throw error;
        }
        if (fn(current) !== undefined)
          throw new Error("Session-free settings storage is read-only");
      },
    },
    { projectTrusted: false },
  );
  checkSettingsErrors(manager, settingsPaths);
  // ProjectTrustStore.get takes a file lock. Supply the same nearest-ancestor
  // lookup from a read-only snapshot to the SDK's noninteractive resolver.
  const projectTrusted = await resolveProjectTrusted({
    cwd: process.cwd(),
    defaultProjectTrust: manager.getDefaultProjectTrust(),
    projectTrustContext: { hasUI: false },
    trustStore: {
      get(cwd) {
        const file = path.join(agent, "trust.json");
        const trust = snapshot(file);
        if (
          typeof trust !== "object" ||
          trust === null ||
          Array.isArray(trust) ||
          Object.values(trust).some(
            (value) => value !== true && value !== false && value !== null,
          )
        ) {
          throw new Error(`Invalid Pi trust store (${file})`);
        }
        let directory = canonicalizePath(resolvePath(cwd));
        for (;;) {
          if (trust[directory] === true || trust[directory] === false)
            return trust[directory];
          const parent = path.dirname(directory);
          if (parent === directory) return null;
          directory = parent;
        }
      },
    },
  });
  manager.setProjectTrusted(projectTrusted);
  checkSettingsErrors(manager, settingsPaths);
  const authPath = path.join(agent, "auth.json");
  const readOnlyCredentials = new ReadOnlyAuthStorage(authPath);
  let refreshedCredentials;
  const credentials = {
    read: (provider, options) =>
      (refreshedCredentials ?? readOnlyCredentials).read(provider, options),
    list: (options) =>
      (refreshedCredentials ?? readOnlyCredentials).list(options),
    // A network catalog refresh can rotate OAuth tokens. Let Pi lock, reload
    // and persist those credentials rather than discarding a rotated token in
    // an in-memory snapshot. Ordinary catalog reads remain lock-free.
    modify: (provider, fn, options) =>
      (refreshedCredentials ??= AuthStorage.create(authPath)).modify(
        provider,
        fn,
        options,
      ),
    delete: (provider, options) =>
      (refreshedCredentials ??= AuthStorage.create(authPath)).delete(
        provider,
        options,
      ),
  };
  const modelsStore = new InMemoryCodingAgentModelsStore();
  for (const [provider, entry] of Object.entries(
    snapshot(path.join(agent, "models-store.json")),
  )) {
    await modelsStore.write(provider, entry);
  }
  const runtime = await ModelRuntime.create({
    credentials,
    modelsStore,
    modelsPath: path.join(agent, "models.json"),
    allowModelNetwork: false,
  });
  if (runtime.getError()) throw new Error(runtime.getError());
  // Use the same resource discovery and provider/virtual-model registration as
  // Pi startup. Services do not construct an AgentSession or emit session_start.
  const services = await createAgentSessionServices({
    cwd: process.cwd(),
    agentDir: agent,
    settingsManager: manager,
    modelRuntime: runtime,
    resourceLoaderOptions: {
      extensionFactories: builtInExtensions,
      noSkills: true,
      noPromptTemplates: true,
      noThemes: true,
      noContextFiles: true,
    },
  });
  checkSettingsErrors(manager, settingsPaths);
  const errors = [
    ...services.diagnostics
      .filter(({ type }) => type === "error")
      .map(({ message }) => message),
    ...services.resourceLoader
      .getExtensions()
      .errors.map(
        ({ path: file, error }) =>
          `Failed to load Pi extension "${file}": ${error}`,
      ),
  ];
  if (errors.length) throw new Error(errors.join("\n"));
  // Registered providers can own a live catalog. Refresh only these providers;
  // the built-in catalog continues to use its installed/cached model data.
  const signal = AbortSignal.timeout(15_000);
  const providers = runtime.getRegisteredProviderIds();
  if (providers.length) {
    const refreshed = await runtime.refresh({
      providers,
      allowNetwork: true,
      signal,
    });
    if (refreshed.aborted)
      throw new Error("Pi extension model discovery timed out");
    // A provider can retain registered/cached fallback models when its live
    // refresh fails. Keep the SDK's catalog usable for every other provider.
    for (const [provider, error] of refreshed.errors) {
      console.warn(
        `Could not discover Pi models for "${provider}": ${error.message}`,
      );
    }
  }
  const models = [...(await runtime.getAvailable(undefined, { signal }))];
  if (runtime.getError()) throw new Error(runtime.getError());
  const settings = manager.getSettings();
  const initial = await findInitialModel({
    scopedModels: [],
    isContinuing: false,
    defaultProvider: settings.defaultProvider,
    defaultModelId: settings.defaultModel,
    defaultThinkingLevel: settings.defaultThinkingLevel,
    modelThinkingLevels: settings.modelThinkingLevels,
    modelRuntime: runtime,
  });
  const identity = (model) =>
    model ? { provider: model.provider, modelId: model.id } : null;
  const capabilities = runtime.getModels().map((model) => ({
    model: identity(model),
    levels: getSupportedThinkingLevels(model),
    isVirtual: model.api === "pi-virtual",
    continuationThinking: clampThinkingLevel(
      model,
      settings.defaultThinkingLevel ?? "medium",
    ),
    defaultThinking: clampThinkingLevel(
      model,
      settings.modelThinkingLevels?.[`${model.provider}/${model.id}`] ??
        settings.defaultThinkingLevel ??
        "medium",
    ),
  }));
  // Only display-safe fields cross the boundary; credentials/base URLs/headers stay in Node.
  writeResult(
    JSON.stringify({
      models: models.map(({ provider, id, name, reasoning, input }) => ({
        provider,
        id,
        name,
        reasoning,
        ...(Array.isArray(input) ? { input: input.filter((kind) => kind === "text" || kind === "image") } : {}),
      })),
      capabilities,
      default: {
        model: identity(initial.model),
        thinking: initial.model
          ? clampThinkingLevel(initial.model, initial.thinkingLevel)
          : null,
      },
    }),
    // Factories may retain timers/listeners. Flush the complete result before
    // exiting this one-shot helper instead of waiting for extension lifetimes.
    () => process.exit(0),
  );
} catch (error) {
  process.stderr.write(String(error?.message ?? error));
  process.stderr.write("\n", () => process.exit(1));
}
