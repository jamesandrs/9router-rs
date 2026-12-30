//! Warp location taxonomy: continental + subregional
//! classification of Cloudflare colos worldwide
//! (447 colos), region matching, fallback reasons.
//! Endpoint decides colo (anycast follows client
//! location); preference is sampling + honest status.

/// Classify a Cloudflare colo into a coarse region.
#[must_use]
pub fn colo_region(colo: &str) -> &'static str {
    match colo {
        "SIN" | "HKG" | "NRT" | "KIX" | "ICN" | "TPE" | "BOM" | "DEL" | "MAA" | "BLR" | "HYD"
        | "CMB" | "DAC" | "KTM" | "CGK" | "KUL" | "BKK" | "SGN" | "HAN" | "MNL" | "PNH" | "RGN"
        | "VTE" | "ISB" | "KHI" | "LHE" | "AMD" | "CCU" | "PNQ" | "COK" | "PAT" | "IXC" | "GAU"
        | "DAD" | "CEB" | "DVO" | "SUB" | "DPS" | "BWN" | "ULN" | "ALA" | "TAS" | "FRU" | "DYU"
        | "ASB" | "GYD" | "TBS" | "EVN" | "KBL" | "PBH" | "MLE" => "asia",
        "SYD" | "MEL" | "PER" | "BNE" | "ADL" | "CBR" | "AKL" | "WLG" | "CHC" | "HBA" | "DRW"
        | "OOL" | "CNS" | "NAN" | "PPT" | "NOU" | "GUM" => "oceania",
        "LHR" | "FRA" | "AMS" | "CDG" | "MAD" | "BCN" | "MXP" | "FCO" | "ZRH" | "VIE" | "PRG"
        | "WAW" | "BUD" | "ARN" | "CPH" | "OSL" | "HEL" | "DUB" | "BRU" | "LIS" | "ATH" | "OTP"
        | "SOF" | "ZAG" | "BEG" | "KEF" | "TLL" | "RIX" | "VNO" | "KBP" | "MSQ" | "IST" | "MAN"
        | "EDI" | "GLA" | "BHX" | "MRS" | "LYS" | "NCE" | "TLS" | "HAM" | "BER" | "MUC" | "DUS"
        | "STR" | "LEJ" | "NUE" | "RTM" | "LUX" | "GVA" | "BSL" | "INN" | "SZG" | "KLU" | "GRZ"
        | "LNZ" | "BTS" | "LJU" | "SKP" | "TIA" | "PRN" | "TGD" | "SJJ" | "KIV" | "ODS" | "LWO"
        | "SKG" | "HER" | "MLA" | "LCA" | "NAP" | "PMO" | "TRN" | "BLQ" | "VRN" | "PSA" | "GOA"
        | "SVQ" | "VLC" | "BIO" | "PMI" | "IBZ" | "OPO" | "FAO" | "GOT" | "MMX" | "BGO" | "TRD"
        | "SVG" | "TOS" | "TMP" | "OUL" | "RKV" | "FAE" => "europe",
        "IAD" | "EWR" | "JFK" | "ORD" | "DFW" | "DEN" | "LAX" | "SJC" | "SEA" | "PDX" | "PHX"
        | "LAS" | "SLC" | "ATL" | "MIA" | "IAH" | "BOS" | "CLT" | "MSP" | "DTW" | "YYZ" | "YVR"
        | "YUL" | "MEX" | "QRO" | "AUS" | "SAT" | "HOU" | "MSY" | "BNA" | "MEM" | "STL" | "MCI"
        | "OMA" | "ICT" | "OKC" | "TUL" | "ABQ" | "TUS" | "ELP" | "BOI" | "RNO" | "SMF" | "OAK"
        | "SNA" | "SAN" | "ONT" | "BUR" | "PSP" | "FAT" | "GEG" | "EUG" | "BIL" | "FAR" | "DSM"
        | "MSN" | "GRR" | "IND" | "CMH" | "CLE" | "PIT" | "BUF" | "ROC" | "SYR" | "ALB" | "BDL"
        | "PVD" | "ORF" | "RIC" | "CHS" | "SAV" | "JAX" | "MCO" | "TPA" | "PBI" | "RSW" | "BHM"
        | "HSV" | "JAN" | "LIT" | "XNA" | "SDF" | "LEX" | "TYS" | "GSO" | "RDU" | "YYC" | "YEG"
        | "YWG" | "YOW" | "YHZ" | "YXE" | "YQR" | "YLW" | "YYJ" | "GDL" | "MTY" | "CUN" | "TIJ"
        | "PVR" | "SJD" | "GUA" | "SAL" | "TGU" | "MGA" | "SJO" | "PTY" | "HAV" | "SDQ" | "SJU"
        | "NAS" | "KIN" | "PAP" | "POS" | "BGI" | "ANC" | "HNL" => "north-america",
        "GRU" | "GIG" | "FOR" | "POA" | "SSA" | "EZE" | "SCL" | "LIM" | "BOG" | "UIO" | "ASU"
        | "MVD" | "BSB" | "CNF" | "CWB" | "REC" | "BEL" | "MAO" | "VCP" | "FLN" | "VIX" | "GYN"
        | "NAT" | "MCZ" | "JPA" | "THE" | "SLZ" | "CGB" | "CGR" | "PMW" | "PVH" | "RBR" | "MCP"
        | "BVB" | "COR" | "MDZ" | "ROS" | "TUC" | "SLA" | "NQN" | "BRC" | "USH" | "ANF" | "IQQ"
        | "PMC" | "CCP" | "MDE" | "CLO" | "BAQ" | "CTG" | "PEI" | "AQP" | "CUZ" | "TRU" | "GYE"
        | "CUE" | "VVI" | "LPB" | "CBB" | "AGT" | "PBM" | "GEO" | "CAY" => "south-america",
        "JNB" | "CPT" | "LOS" | "ACC" | "NBO" | "DAR" | "ADD" | "CAI" | "CMN" | "TUN" | "ALG"
        | "LAD" | "MPM" | "DUR" | "PLZ" | "WDH" | "GBE" | "HRE" | "LUN" | "LLW" | "BLZ" | "EBB"
        | "KGL" | "BJM" | "JUB" | "MGQ" | "DJI" | "ASM" | "KRT" | "JIB" | "ABJ" | "DKR" | "BKO"
        | "OUA" | "NIM" | "LFW" | "COO" | "CKY" | "FNA" | "ROB" | "MLW" | "BJL" | "OXB" | "NKC"
        | "NDJ" | "BGF" | "LBV" | "BZV" | "FIH" | "SSG" | "TMS" | "RAK" | "AGA" | "TNG" | "ORN"
        | "DJE" | "MIR" | "LXR" | "HRG" | "SSH" | "SEZ" | "MRU" | "RUN" | "TNR" | "DZA" => "africa",
        "DXB" | "DOH" | "BAH" | "KWI" | "MCT" | "RUH" | "JED" | "TLV" | "AMM" | "BEY" | "BGW"
        | "AUH" | "SHJ" | "DMM" | "MED" | "AHB" | "TIF" | "YNB" | "HAS" | "ELQ" | "TUU" | "GIZ"
        | "EAM" | "DQM" | "SLL" | "OHS" | "HSI" | "HBE" | "AQJ" | "ADJ" | "ETH" | "HFA" | "BSR"
        | "EBL" | "ISU" | "NJF" | "XNH" | "SAH" | "ADE" | "RIY" => "middle-east",
        _ => "unknown",
    }
}

/// Continental grouping of a colo region.
#[must_use]
pub fn colo_continent(colo: &str) -> &'static str {
    match colo_region(colo) {
        "asia" | "oceania" => "apac",
        "north-america" | "south-america" => "america",
        "europe" => "europe",
        "africa" => "africa",
        "middle-east" => "middle-east",
        _ => "unknown",
    }
}

/// Subregional classification (finer than continent):
/// southeast/east/south/central asia, western/eastern/
/// northern/southern/central europe, north/west/east/
/// southern africa, central-america, caribbean; other
/// colos fall back to their coarse region.
#[must_use]
pub fn colo_subregion(colo: &str) -> &'static str {
    match colo {
        "SIN" | "CGK" | "KUL" | "BKK" | "SGN" | "HAN" | "MNL" | "PNH" | "RGN" | "VTE" | "DAD"
        | "CEB" | "DVO" | "SUB" | "DPS" | "BWN" => "southeast-asia",
        "HKG" | "NRT" | "KIX" | "ICN" | "TPE" | "ULN" => "east-asia",
        "BOM" | "DEL" | "MAA" | "BLR" | "HYD" | "CMB" | "DAC" | "KTM" | "ISB" | "KHI" | "LHE"
        | "AMD" | "CCU" | "PNQ" | "COK" | "PAT" | "IXC" | "GAU" | "PBH" | "MLE" => "south-asia",
        "ALA" | "TAS" | "FRU" | "DYU" | "ASB" | "GYD" | "TBS" | "EVN" | "KBL" => "central-asia",
        "LHR" | "AMS" | "CDG" | "BRU" | "DUB" | "MAN" | "EDI" | "GLA" | "BHX" | "MRS" | "LYS"
        | "NCE" | "TLS" | "RTM" | "LUX" => "western-europe",
        "FRA" | "ZRH" | "VIE" | "PRG" | "WAW" | "BUD" | "HAM" | "BER" | "MUC" | "DUS" | "STR"
        | "LEJ" | "NUE" | "GVA" | "BSL" | "BTS" | "LJU" | "ZAG" => "central-europe",
        "ARN" | "CPH" | "OSL" | "HEL" | "KEF" | "TLL" | "RIX" | "VNO" | "GOT" | "MMX" | "BGO"
        | "TRD" | "SVG" | "TOS" | "TMP" | "OUL" | "RKV" | "FAE" => "northern-europe",
        "MAD" | "BCN" | "MXP" | "FCO" | "LIS" | "ATH" | "NAP" | "PMO" | "TRN" | "BLQ" | "SVQ"
        | "VLC" | "BIO" | "PMI" | "OPO" | "FAO" | "SKG" | "HER" | "MLA" | "LCA" => {
            "southern-europe"
        }
        "OTP" | "SOF" | "BEG" | "KBP" | "MSQ" | "SKP" | "TIA" | "PRN" | "TGD" | "SJJ" | "KIV"
        | "ODS" | "LWO" | "IST" => "eastern-europe",
        "CAI" | "CMN" | "TUN" | "ALG" | "RAK" | "AGA" | "TNG" | "ORN" | "DJE" | "MIR" | "LXR"
        | "HRG" | "SSH" | "KRT" => "north-africa",
        "LOS" | "ACC" | "ABJ" | "DKR" | "BKO" | "OUA" | "NIM" | "LFW" | "COO" | "CKY" | "FNA"
        | "ROB" | "BJL" | "OXB" | "NKC" => "west-africa",
        "NBO" | "DAR" | "ADD" | "EBB" | "KGL" | "BJM" | "JUB" | "MGQ" | "DJI" | "ASM" => {
            "east-africa"
        }
        "JNB" | "CPT" | "DUR" | "PLZ" | "WDH" | "GBE" | "HRE" | "LUN" | "LLW" | "BLZ" | "LAD"
        | "MPM" => "southern-africa",
        "MEX" | "QRO" | "GDL" | "MTY" | "CUN" | "TIJ" | "PVR" | "SJD" | "GUA" | "SAL" | "TGU"
        | "MGA" | "SJO" | "PTY" => "central-america",
        "HAV" | "SDQ" | "SJU" | "NAS" | "KIN" | "PAP" | "POS" | "BGI" => "caribbean",
        _ => colo_region(colo),
    }
}

/// Whether `colo` satisfies preferred `region`
/// (`apac`/`auto` = asia + oceania, APAC priority;
/// `america` = north + south; `any` always matches).
#[must_use]
pub fn region_matches(preferred: &str, colo: &str) -> bool {
    match preferred {
        "any" | "" => true,
        "apac" | "auto" => matches!(colo_region(colo), "asia" | "oceania"),
        "america" => matches!(colo_region(colo), "north-america" | "south-america"),
        other => {
            colo_region(colo) == other
                || colo_subregion(colo) == other
                || colo_continent(colo) == other
        }
    }
}

/// Honest region outcome: match, or anycast fallback
/// reason (e.g. south-america preference served from a
/// north-america colo = Americas fallback).
#[must_use]
pub fn region_reason(preferred: &str, colo: &str) -> String {
    if region_matches(preferred, colo) {
        return format!("{preferred} matched by colo {colo}");
    }
    let actual = colo_region(colo);
    if preferred == "south-america" && actual == "north-america" {
        return format!(
            "south-america unavailable via anycast from here; Americas fallback colo {colo} (use region=america)"
        );
    }
    format!(
        "{preferred} unmet: anycast colo {colo} is {actual} (colo follows client location; best-effort)"
    )
}

/// Country (ISO alpha-2) of a Cloudflare colo, major
/// colos worldwide; unknown colo = empty. Trace
/// `loc=` is the egress-IP country and stays primary;
/// colo country is classification only (SIN colo
/// egress often geolocates ID; that does not make an
/// SG target matched — see `country_matches`).
#[must_use]
pub fn colo_country(colo: &str) -> &'static str {
    match colo {
        "SIN" => "SG",
        "CGK" | "SUB" | "DPS" => "ID",
        "KUL" => "MY",
        "BWN" => "BN",
        "BKK" => "TH",
        "SGN" | "HAN" | "DAD" => "VN",
        "MNL" | "CEB" | "DVO" => "PH",
        "PNH" => "KH",
        "RGN" => "MM",
        "VTE" => "LA",
        "HKG" => "HK",
        "TPE" => "TW",
        "NRT" | "KIX" => "JP",
        "ICN" => "KR",
        "BOM" | "DEL" | "MAA" | "BLR" | "HYD" | "AMD" | "CCU" | "PNQ" | "COK" | "PAT" | "IXC"
        | "GAU" => "IN",
        "CMB" => "LK",
        "DAC" => "BD",
        "KTM" => "NP",
        "ISB" | "KHI" | "LHE" => "PK",
        "ULN" => "MN",
        "ALA" => "KZ",
        "TAS" => "UZ",
        "FRU" => "KG",
        "DYU" => "TJ",
        "ASB" => "TM",
        "GYD" => "AZ",
        "TBS" => "GE",
        "EVN" => "AM",
        "KBL" => "AF",
        "PBH" => "BT",
        "MLE" => "MV",
        "SYD" | "MEL" | "PER" | "BNE" | "ADL" | "CBR" | "HBA" | "DRW" | "OOL" | "CNS" => "AU",
        "AKL" | "WLG" | "CHC" => "NZ",
        "NAN" => "FJ",
        "PPT" => "PF",
        "NOU" => "NC",
        "GUM" => "GU",
        "LHR" | "MAN" | "EDI" | "GLA" | "BHX" => "GB",
        "FRA" | "HAM" | "BER" | "MUC" | "DUS" | "STR" | "LEJ" | "NUE" => "DE",
        "AMS" | "RTM" => "NL",
        "CDG" | "MRS" | "LYS" | "NCE" | "TLS" => "FR",
        "MAD" | "BCN" | "SVQ" | "VLC" | "BIO" | "PMI" | "IBZ" => "ES",
        "MXP" | "FCO" | "NAP" | "PMO" | "TRN" | "BLQ" | "VRN" | "PSA" | "GOA" => "IT",
        "ZRH" | "GVA" | "BSL" => "CH",
        "VIE" | "INN" | "SZG" | "KLU" | "GRZ" | "LNZ" => "AT",
        "PRG" => "CZ",
        "WAW" => "PL",
        "BUD" => "HU",
        "ARN" | "GOT" | "MMX" => "SE",
        "CPH" => "DK",
        "OSL" | "BGO" | "TRD" | "SVG" | "TOS" => "NO",
        "HEL" | "TMP" | "OUL" => "FI",
        "DUB" => "IE",
        "BRU" => "BE",
        "LIS" | "OPO" | "FAO" => "PT",
        "ATH" | "SKG" | "HER" => "GR",
        "OTP" => "RO",
        "SOF" => "BG",
        "ZAG" => "HR",
        "BEG" => "RS",
        "KEF" | "RKV" => "IS",
        "TLL" => "EE",
        "RIX" => "LV",
        "VNO" => "LT",
        "KBP" | "ODS" | "LWO" => "UA",
        "MSQ" => "BY",
        "IST" => "TR",
        "LUX" => "LU",
        "BTS" => "SK",
        "LJU" => "SI",
        "SKP" => "MK",
        "TIA" => "AL",
        "PRN" => "XK",
        "TGD" => "ME",
        "SJJ" => "BA",
        "KIV" => "MD",
        "MLA" => "MT",
        "LCA" => "CY",
        "FAE" => "FO",
        _ => colo_country_west(colo),
    }
}

fn colo_country_west(colo: &str) -> &'static str {
    match colo {
        "YYZ" | "YVR" | "YUL" | "YYC" | "YEG" | "YWG" | "YOW" | "YHZ" | "YXE" | "YQR" | "YLW"
        | "YYJ" => "CA",
        "MEX" | "QRO" | "GDL" | "MTY" | "CUN" | "TIJ" | "PVR" | "SJD" => "MX",
        "GUA" => "GT",
        "SAL" => "SV",
        "TGU" => "HN",
        "MGA" => "NI",
        "SJO" => "CR",
        "PTY" => "PA",
        "HAV" => "CU",
        "SDQ" => "DO",
        "SJU" => "PR",
        "NAS" => "BS",
        "KIN" => "JM",
        "PAP" => "HT",
        "POS" => "TT",
        "BGI" => "BB",
        "GRU" | "GIG" | "FOR" | "POA" | "SSA" | "BSB" | "CNF" | "CWB" | "REC" | "BEL" | "MAO"
        | "VCP" | "FLN" | "VIX" | "NAT" | "MCZ" | "JPA" | "THE" | "SLZ" | "CGB" | "CGR" | "PMW"
        | "PVH" | "RBR" | "MCP" | "BVB" => "BR",
        "EZE" | "COR" | "MDZ" | "ROS" | "TUC" | "SLA" | "NQN" | "BRC" | "USH" => "AR",
        "SCL" | "ANF" | "IQQ" | "PMC" | "CCP" => "CL",
        "LIM" | "AQP" | "CUZ" | "TRU" => "PE",
        "BOG" | "MDE" | "CLO" | "BAQ" | "CTG" | "PEI" => "CO",
        "UIO" | "GYE" | "CUE" => "EC",
        "ASU" | "AGT" => "PY",
        "MVD" => "UY",
        "VVI" | "LPB" | "CBB" => "BO",
        "PBM" => "SR",
        "GEO" => "GY",
        "CAY" => "GF",
        "JNB" | "CPT" | "DUR" | "PLZ" => "ZA",
        "LOS" => "NG",
        "ACC" => "GH",
        "NBO" => "KE",
        "DAR" => "TZ",
        "ADD" => "ET",
        "CAI" | "LXR" | "HRG" | "SSH" | "HBE" => "EG",
        "CMN" | "RAK" | "AGA" | "TNG" => "MA",
        "TUN" | "DJE" | "MIR" => "TN",
        "ALG" | "ORN" => "DZ",
        "LAD" => "AO",
        "MPM" => "MZ",
        "WDH" => "NA",
        "GBE" => "BW",
        "HRE" => "ZW",
        "LUN" => "ZM",
        "LLW" | "BLZ" => "MW",
        "EBB" => "UG",
        "KGL" => "RW",
        "BJM" => "BI",
        "JUB" => "SS",
        "MGQ" => "SO",
        "DJI" | "JIB" => "DJ",
        "ASM" => "ER",
        "KRT" => "SD",
        "ABJ" => "CI",
        "DKR" => "SN",
        "BKO" => "ML",
        "OUA" => "BF",
        "NIM" => "NE",
        "LFW" => "TG",
        "COO" => "BJ",
        "CKY" => "GN",
        "FNA" => "SL",
        "ROB" | "MLW" => "LR",
        "BJL" => "GM",
        "OXB" => "GW",
        "NKC" => "MR",
        "NDJ" => "TD",
        "BGF" => "CF",
        "LBV" => "GA",
        "BZV" => "CG",
        "FIH" => "CD",
        "SSG" => "GQ",
        "TMS" => "ST",
        "SEZ" => "SC",
        "MRU" => "MU",
        "RUN" => "RE",
        "TNR" => "MG",
        "DZA" => "YT",
        "DXB" | "AUH" | "SHJ" => "AE",
        "DOH" => "QA",
        "BAH" => "BH",
        "KWI" => "KW",
        "MCT" | "SLL" | "OHS" | "DQM" | "HSI" => "OM",
        "RUH" | "JED" | "DMM" | "MED" | "AHB" | "TIF" | "YNB" | "HAS" | "ELQ" | "TUU" | "GIZ"
        | "EAM" => "SA",
        "TLV" | "ETH" | "HFA" => "IL",
        "AMM" | "AQJ" | "ADJ" => "JO",
        "BEY" => "LB",
        "BGW" | "BSR" | "EBL" | "ISU" | "NJF" | "XNH" => "IQ",
        "SAH" | "ADE" | "RIY" => "YE",
        _ => "",
    }
}

/// Whether sampled egress satisfies country target.
/// Trace country only: that is the egress-IP country
/// the provider sees. Colo country is reported
/// separately and must not inflate the match (device
/// SIN colo egress geolocates ID, so an SG target on
/// that egress is unmet, not matched via colo).
/// Empty target always matches (loop off).
#[must_use]
pub fn country_matches(target: &str, trace_country: &str, _colo: &str) -> bool {
    target.is_empty() || trace_country.eq_ignore_ascii_case(target)
}

/// Country a reactive quota burn marks burnt: the
/// loop country that was attempted, not the trace
/// country. Device SIN egress always traces ID, so
/// burning trace country burnt ID on every hop and
/// the loop oscillated SG<->MY, skipping ID forever
/// while SG/MY never burnt. Falls back to trace
/// country only when no loop target exists.
#[must_use]
pub fn attempted_country(
    countries: &[String],
    country_index: usize,
    configured: &str,
    trace_country: &str,
) -> String {
    if !configured.is_empty() {
        return configured.to_string();
    }
    if countries.is_empty() {
        return trace_country.to_string();
    }
    countries[country_index % countries.len()].clone()
}

/// Whether a rotation advances the country loop.
/// Manual/proactive/reactive rotations advance (a
/// reactive quota hop tries the next country);
/// connect-retry keeps the current target so a
/// transport retry does not consume a loop step.
#[must_use]
pub fn country_advances(reason: &str) -> bool {
    matches!(reason, "manual" | "proactive" | "reactive")
}

/// Honest country outcome for status: matched by
/// trace country, or unmet with the actual egress
/// country/colo and why (same anycast pool; colo
/// follows client location, wider scan may still
/// only find the burnt colo, e.g. SIN).
#[must_use]
pub fn country_reason(target: &str, trace_country: &str, colo: &str, colo_burnt: bool) -> String {
    if target.is_empty() {
        return "country loop off".to_string();
    }
    if country_matches(target, trace_country, colo) {
        return format!("{target} matched by egress country {trace_country} (colo {colo})");
    }
    let burnt = if colo_burnt { ", colo quota-burnt" } else { "" };
    format!(
        "{target} unmet: egress country {trace_country} via colo {colo}{burnt} (same Cloudflare anycast pool; country preference is sampling, colo follows client location)"
    )
}

/// Canonical Warp quota provider for a lane slug.
/// OpenCode/Zen and Kilo are separate per-IP cooldown
/// domains: a Zen 429 must not burn the same egress
/// for Kilo (and vice versa). Custom lanes keep their
/// own slug; empty/manual means any provider.
#[must_use]
pub fn quota_provider(lane: &str) -> String {
    match lane.trim().to_ascii_lowercase().as_str() {
        "zen" | "opencode" | "opencode-zen" | "oc" => "zen".to_string(),
        "kilo" | "kilocode" | "kilo-gateway" | "kc" => "kilo".to_string(),
        other => other
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect(),
    }
}

/// Rolling per-IP cooldown window for a provider.
/// Harry (2026-12-30): OpenCode is a 5-hour window,
/// not a UTC-day reset (status showed 17.5h to UTC
/// midnight). Kilo gets its own separate 5-hour
/// per-IP cooldown domain; custom lanes use the
/// configured burntMinutes. Zen/Kilo are automatic:
/// no manual config changes their 5h window.
#[must_use]
pub fn quota_window_seconds(provider: &str, burnt_minutes: i64) -> i64 {
    match quota_provider(provider).as_str() {
        "zen" | "kilo" => 5 * 3_600,
        _ => burnt_minutes.clamp(5, 1_440) * 60,
    }
}

/// Legacy UTC-midnight helper kept for old callers/tests;
/// quota status no longer uses it as the free reset.
#[must_use]
pub fn quota_reset_unix(now: i64) -> i64 {
    (now.div_euclid(86_400) + 1) * 86_400
}

/// Best probed region to aim for: a probed non-burnt
/// APAC colo first (non-SIN escape), then any probed
/// non-burnt colo; empty when every probed colo is
/// burnt or nothing is probed yet. Returns
/// (colo, region).
#[must_use]
pub fn best_region<'a>(
    probes: impl IntoIterator<Item = &'a str>,
    is_burnt_colo: impl Fn(&str) -> bool,
) -> (String, String) {
    let mut fallback = String::new();
    for colo in probes {
        if colo.is_empty() || is_burnt_colo(colo) {
            continue;
        }
        if region_matches("apac", colo) {
            return (colo.to_string(), colo_region(colo).to_string());
        }
        if fallback.is_empty() {
            fallback = colo.to_string();
        }
    }
    if fallback.is_empty() {
        (String::new(), String::new())
    } else {
        let region = colo_region(&fallback).to_string();
        (fallback, region)
    }
}

/// Next country in the loop after `current`, skipping
/// burnt ones (`is_burnt`); loops back to the start.
/// All burnt (or single-country loop) returns the
/// plain next so rotation never bricks.
#[must_use]
pub fn next_country(
    countries: &[String],
    current: &str,
    is_burnt: impl Fn(&str) -> bool,
) -> String {
    if countries.is_empty() {
        return String::new();
    }
    let start = countries
        .iter()
        .position(|c| c.eq_ignore_ascii_case(current))
        .map_or(0, |index| index + 1);
    for offset in 0..countries.len() {
        let candidate = &countries[(start + offset) % countries.len()];
        if !is_burnt(candidate) {
            return candidate.clone();
        }
    }
    countries[start % countries.len()].clone()
}
