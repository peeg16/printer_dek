//! Toner density ("print darkness") on HP printers, over LEDM.
//!
//! `PrintConfigCap.xml` lists the levels the printer takes (`moreDensity1`
//! … `moreDensity5` on the LaserJet Pro M126nw, factory default 3) and
//! `PrintConfigDyn.xml` holds the current one. A higher level lays down more
//! toner: darker, crisper text, at the cost of toner.

use roxmltree::Document;
use serde::Serialize;

use crate::client::Printer;
use crate::error::{Error, Result};
use crate::xml::descendants;

const DYN: &str = "/DevMgmt/PrintConfigDyn.xml";
const CAP: &str = "/DevMgmt/PrintConfigCap.xml";
const PREFIX: &str = "moreDensity";

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Density {
    /// Current level, when the printer reports one.
    pub level: Option<u8>,
    /// Levels it accepts, lowest first. Empty: not adjustable.
    pub levels: Vec<u8>,
}

/// Every `PrintDensityValue` level in a document, in order.
pub fn levels_in(xml: &str) -> Result<Vec<u8>> {
    let doc = Document::parse(xml)?;
    let mut levels: Vec<u8> = descendants(doc.root_element(), "PrintDensityValue")
        .filter_map(|n| n.text())
        .filter_map(|t| t.trim().strip_prefix(PREFIX)?.parse().ok())
        .collect();
    levels.dedup();
    Ok(levels)
}

pub async fn get(p: &Printer) -> Result<Density> {
    let (dyn_xml, cap_xml) = tokio::join!(p.get_text(DYN), p.get_text(CAP));
    let mut levels = levels_in(&cap_xml?)?;
    levels.sort_unstable();
    Ok(Density { level: levels_in(&dyn_xml?)?.first().copied(), levels })
}

pub fn set_xml(level: u8) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<prncfgdyn2:PrintConfigDyn "#,
            r#"xmlns:prncfgdyn="http://www.hp.com/schemas/imaging/con/ledm/printconfigdyn/2007/11/02" "#,
            r#"xmlns:prncfgdyn2="http://www.hp.com/schemas/imaging/con/ledm/printconfigdyn/2009/05/06" "#,
            r#"xmlns:dd="http://www.hp.com/schemas/imaging/con/dictionaries/1.0/">"#,
            "<prncfgdyn:PrintDensity>",
            "<dd:PrintDensityValue>{prefix}{level}</dd:PrintDensityValue>",
            "<dd:PrintDensityType>highlight</dd:PrintDensityType>",
            "<dd:PrintDensityColor>black</dd:PrintDensityColor>",
            "</prncfgdyn:PrintDensity>",
            "</prncfgdyn2:PrintConfigDyn>"
        ),
        prefix = PREFIX,
        level = level
    )
}

/// Set the level, then read it back: printers can ignore a PUT silently.
pub async fn set(p: &Printer, level: u8) -> Result<Density> {
    let current = get(p).await?;
    if !current.levels.contains(&level) {
        return Err(Error::invalid_with("density_level", &[("level", level.to_string())]));
    }
    p.put_xml(DYN, set_xml(level)).await?;
    let after = get(p).await?;
    if after.level != Some(level) {
        return Err(Error::Protocol(format!("printer kept density {:?} instead of {level}", after.level)));
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP_XML: &str = r#"<prncfgcap:PrintConfigCap xmlns:prncfgcap="a" xmlns:dd="b">
      <prncfgcap:PrintDensitySettingsCap><prncfgcap:PrintDensityValueSupport>
        <dd:PrintDensityValue>moreDensity1</dd:PrintDensityValue>
        <dd:PrintDensityValue>moreDensity2</dd:PrintDensityValue>
        <dd:PrintDensityValue>moreDensity3</dd:PrintDensityValue>
        <dd:PrintDensityValue>moreDensity4</dd:PrintDensityValue>
        <dd:PrintDensityValue>moreDensity5</dd:PrintDensityValue>
      </prncfgcap:PrintDensityValueSupport></prncfgcap:PrintDensitySettingsCap></prncfgcap:PrintConfigCap>"#;

    const DYN_XML: &str = r#"<prncfgdyn2:PrintConfigDyn xmlns:prncfgdyn2="a" xmlns:prncfgdyn="c" xmlns:dd="b">
      <dd:ResolutionSetting>fast1200dpi</dd:ResolutionSetting>
      <prncfgdyn:PrintDensity><dd:PrintDensityValue>moreDensity3</dd:PrintDensityValue>
      <dd:PrintDensityType>highlight</dd:PrintDensityType></prncfgdyn:PrintDensity></prncfgdyn2:PrintConfigDyn>"#;

    #[test]
    fn reads_levels_and_current_value() {
        assert_eq!(levels_in(CAP_XML).unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(levels_in(DYN_XML).unwrap(), vec![3]);
    }

    #[test]
    fn set_document_is_valid_and_round_trips() {
        assert_eq!(levels_in(&set_xml(4)).unwrap(), vec![4]);
    }
}
