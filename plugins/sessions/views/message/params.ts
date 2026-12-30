/**
 * Pure JSON parameter extraction, detail-section ordering, and line-capping
 * helpers shared by inline desktop tool disclosures and the mobile Model Sheet.
 */
import type { SectionDto } from "../state/types";

const MAX_PARAM_JSON_BYTES = 65536;
const MAX_PARAM_FIELDS = 40;
const MULTILINE_SCALAR_CHARS = 72;

export type ParamPrimitiveKind = "string" | "number" | "boolean" | "null" | "json";

export interface StructuredParamField {
  key: string;
  value: string;
  multiline: boolean;
  complex: boolean;
  primitiveKind: ParamPrimitiveKind;
}

export interface ParsedStructuredParams {
  fields: StructuredParamField[];
  rawJson: string;
}

/** Parses a JSON object section into structured parameter rows, or returns `null`. */
export function parseStructuredParams(section: SectionDto): ParsedStructuredParams | null {
  const raw = (section.formatted ?? section.text).trim();
  if (raw.length === 0 || raw.length > MAX_PARAM_JSON_BYTES) return null;
  if (!raw.startsWith("{") || !raw.endsWith("}")) return null;

  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }

  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }

  const entries = Object.entries(parsed as Record<string, unknown>);
  if (entries.length === 0 || entries.length > MAX_PARAM_FIELDS) {
    return null;
  }

  const fields: StructuredParamField[] = entries.map(([key, value]) => {
    if (value === null) {
      return {
        key,
        value: "null",
        multiline: false,
        complex: false,
        primitiveKind: "null",
      };
    }
    if (typeof value === "boolean") {
      return {
        key,
        value: value ? "true" : "false",
        multiline: false,
        complex: false,
        primitiveKind: "boolean",
      };
    }
    if (typeof value === "number") {
      return {
        key,
        value: String(value),
        multiline: false,
        complex: false,
        primitiveKind: "number",
      };
    }
    if (typeof value === "string") {
      return {
        key,
        value,
        multiline: value.includes("\n") || value.length > MULTILINE_SCALAR_CHARS,
        complex: false,
        primitiveKind: "string",
      };
    }
    const serialized = JSON.stringify(value, null, 2) ?? String(value);
    return {
      key,
      value: serialized,
      multiline: true,
      complex: true,
      primitiveKind: "json",
    };
  });

  return {
    fields,
    rawJson: section.formatted ?? JSON.stringify(parsed, null, 2),
  };
}

/** True when a projected section represents tool input/parameters. */
export function isInputSection(section: SectionDto, inputLabel: string): boolean {
  const label = section.label.trim();
  return label.length > 0 && (label === inputLabel || label === "Input" || label === "输入");
}

function sectionRank(
  section: SectionDto,
  labels: { input: string; output: string; raw: string },
): number {
  const label = section.label.trim();
  if (isInputSection(section, labels.input)) return 0;
  if (label === labels.output || label === "Output" || label === "输出") return 2;
  if (label === labels.raw || label === "Raw record" || label === "原始记录") return 3;
  return 1;
}

/**
 * Stably orders sections for detail inspection:
 * Input (parameters) -> Detail/other -> Output -> Raw record.
 */
export function orderDetailSections(
  sections: SectionDto[],
  labels: { input: string; output: string; raw: string },
): SectionDto[] {
  return sections
    .map((section, index) => ({ section, index, rank: sectionRank(section, labels) }))
    .sort((a, b) => (a.rank !== b.rank ? a.rank - b.rank : a.index - b.index))
    .map((entry) => entry.section);
}

/** Counts physical lines in `text` (at least 1 for non-empty strings). */
export function countLines(text: string): number {
  if (text.length === 0) return 0;
  let count = 1;
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) === 10) count += 1;
  }
  return count;
}

/** Returns at most the first `maxLines` lines of `text`. */
export function truncateLines(text: string, maxLines: number): string {
  if (maxLines <= 0 || text.length === 0) return "";
  let lines = 1;
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) === 10) {
      if (lines >= maxLines) return text.slice(0, i);
      lines += 1;
    }
  }
  return text;
}
