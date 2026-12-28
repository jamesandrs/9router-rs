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
