#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    use society_server::persistence;
    use society_sim::{Event, EventKind, Place, World};

    struct FixtureDir(PathBuf);

    impl FixtureDir {
        fn new(case: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("society-batch-{}-{case}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn society(path: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_society"));
        command.env("SOCIETY_SAVE_PATH", path).arg("--headless");
        command
    }

    fn grow(path: &Path, population: u64, buildings: usize, limit: u64) -> Output {
        society(path)
            .args(["--seed", "31", "--grow-until"])
            .arg(population.to_string())
            .arg(buildings.to_string())
            .arg("--turn-limit")
            .arg(limit.to_string())
            .output()
            .unwrap()
    }

    #[test]
    fn large_growth_batch_checkpoints_the_exact_qualifying_turn() {
        let dir = FixtureDir::new("compact");
        let path = dir.join("village.soc");
        let mut starting = World::founding(7);
        let witness = Event {
            turn: 0,
            actor: "observer".into(),
            place: Place::Hut,
            kind: EventKind::System,
            action: "fixture".into(),
            text: "A founding record".into(),
            spoken: false,
            social: None,
            intensity: None,
            grounded: None,
            divine: false,
        };
        for _ in 0..32_768 {
            starting.push_event(witness.clone());
        }
        let mut expected = starting.clone();
        while expected.population() <= starting.population()
            && expected.completed_buildings() <= starting.completed_buildings()
        {
            assert!(expected.turn < 500);
            society_sim::step(&mut expected).unwrap();
        }
        persistence::save(&starting, &path).unwrap();
        let output = grow(
            &path,
            expected.population(),
            expected.completed_buildings(),
            expected.turn,
        );
        assert!(output.status.success(), "{:?}", output.stderr);
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"SOCSAVE3"));

        let original = dir.join("expected.json");
        persistence::save(&expected, &original).unwrap();
        let exported = dir.join("export.json");
        let output = society(&path)
            .arg("--export-save")
            .arg(&exported)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(
            fs::read(original).unwrap().eq(&fs::read(exported).unwrap()),
            "portable export differs from the qualifying engine state"
        );

        assert!(grow(&path, expected.population(), 0, 0).status.success());
        assert!(
            fs::read(&path).unwrap().eq(&bytes),
            "a satisfied target rewrote the checkpoint"
        );
        assert!(!grow(&path, u64::MAX, usize::MAX, 1).status.success());
        assert!(
            fs::read(path).unwrap().eq(&bytes),
            "the exhausted batch modified the input"
        );
    }

    #[test]
    fn an_already_reached_target_uses_existing_bytes_or_saves_a_new_village() {
        let dir = FixtureDir::new("satisfied");
        let path = dir.join("village.json");
        let output = grow(&path, 1, 0, 0);
        assert!(output.status.success(), "{:?}", output.stderr);
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(b"{\"version\":2,"));
        let mut noncanonical = saved;
        noncanonical.push(b'\n');
        fs::write(&path, &noncanonical).unwrap();

        let output = grow(&path, 1, 0, 0);
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(fs::read(path).unwrap(), noncanonical);
    }
}
