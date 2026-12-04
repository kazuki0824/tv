use maleicacid_arib_si_engine_core::codec_probe_dto::{
    AacAdtsConfigurationDto, AacConfigurationMatchDto, AacConfigurationProbeDto,
    AacFramePresentationDto, AacFrontPairDto, AacProbeStatusDto, AdtsConfigurationDto,
};
use maleicacid_arib_si_engine_core::runtime_snapshot_dto::{
    BroadcastSystemDto, BulkSnapshotDto, CaDescriptorScopeDto, CaMetadataSourceDto,
    EitTimingStateDto, ElementaryStreamKindDto, SiCollectionSnapshotDto, SiParseStatusDto,
    SmdSemanticStateDto,
};
use serde_generate::{kotlin, CodeGeneratorConfig, SourceInstaller};
use serde_reflection::{Tracer, TracerConfig};
use std::env;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let output_root = env::args()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: maleicacid-si-kotlin-bindings <kotlin-source-root>")?;

    let mut tracer = Tracer::new(TracerConfig::default());
    tracer.trace_simple_type::<AacConfigurationProbeDto>()?;
    tracer.trace_simple_type::<AacAdtsConfigurationDto>()?;
    tracer.trace_simple_type::<AacFramePresentationDto>()?;
    tracer.trace_simple_type::<AacFrontPairDto>()?;
    tracer.trace_simple_type::<AdtsConfigurationDto>()?;
    tracer.trace_simple_type::<AacProbeStatusDto>()?;
    tracer.trace_simple_type::<AacConfigurationMatchDto>()?;
    tracer.trace_simple_type::<BulkSnapshotDto>()?;
    tracer.trace_simple_type::<SiCollectionSnapshotDto>()?;
    tracer.trace_simple_type::<SiParseStatusDto>()?;
    tracer.trace_simple_type::<EitTimingStateDto>()?;
    tracer.trace_simple_type::<ElementaryStreamKindDto>()?;
    tracer.trace_simple_type::<BroadcastSystemDto>()?;
    tracer.trace_simple_type::<SmdSemanticStateDto>()?;
    tracer.trace_simple_type::<CaDescriptorScopeDto>()?;
    tracer.trace_simple_type::<CaMetadataSourceDto>()?;
    let registry = tracer.registry()?;

    let config = CodeGeneratorConfig::new("com.maleicacid.tvinput.aribsi.generated".to_string())
        .with_serialization(false);
    let generated_dir = output_root.join("com/maleicacid/tvinput/aribsi/generated");
    let installer = kotlin::Installer::new(output_root);
    installer.install_module(&config, &registry)?;
    normalize_generated_kotlin(&generated_dir)?;
    Ok(())
}

fn normalize_generated_kotlin(dir: &Path) -> Result<(), Box<dyn Error>> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("kt") {
            continue;
        }
        let source = fs::read_to_string(&path)?
            .replace("com.maleicacid.tvinput.aribsi.generated.", "")
            .replace("kotlin.collections.List", "List");
        let lines: Vec<&str> = source.lines().collect();
        let mut content = String::new();
        let mut index = 0;
        while index < lines.len() {
            let line = lines[index];
            if line.ends_with(" {") && lines.get(index + 1).is_some_and(|next| next.trim() == "}") {
                content.push_str(&line[..line.len() - 2]);
                content.push('\n');
                index += 2;
                continue;
            }
            content.push_str(line);
            content.push('\n');
            index += 1;
        }
        content.truncate(content.trim_end_matches('\n').len());
        content.push('\n');
        fs::write(path, content)?;
    }
    Ok(())
}
