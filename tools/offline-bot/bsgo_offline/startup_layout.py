"""Select observation geometry from a discovered physical game client size.

Dimensions do not identify HUD scale. The enlarged-HUD profile remains explicit.
At other sizes the startup calibration measures the HUD scale (hud_scale.py);
once confirmed, the scaled readers publish the routine fields and the routines
in SCALED_ROUTINES may run. Until then the older region registration across
fresh captures supplies experimental observation only.
"""
from dataclasses import dataclass
from types import SimpleNamespace

from PIL import Image

from .mining_recognition import MiningHudRecognizer, MINING_FIELDS
from .recognition import HUD_FIELDS, RecognitionResult, load_hud_reader
from .state import FieldValue
from .hud_calibration import HudAnchorCalibrator
from .game_state import GameStateReader
from .selected_target import SelectedTargetReader
from .hud_layout import HudLayoutMonitor
from .hud_scale import HudScaleTracker, ScaledHudReader
from .squad_targets import read_squad_targets


PROFILE = "largehud-20261003"
CALIBRATED_SIZE = (2560, 1440)
NATIVE_BAND = .005   # a measured HUD factor this near 1 is the native large HUD (the card pins it to ~0.1%)
# Routines whose readings all have scaled readers (hud_scale.py), so they may
# run at any client size once the startup calibration confirms the HUD factor.
SCALED_ROUTINES = ("npc_fight", "scan_selected", "auto_scan_selected", "scan_nearby_unscanned", "scan_field", "auto_mine",
                   "spectris_farm", "ship_change", "travel", "ui_probe", "gear_change")


@dataclass(frozen=True)
class StartupLayout:
    client_size: tuple[int, int]

    def __post_init__(self):
        size = tuple(self.client_size)
        if len(size) != 2 or any(type(value) is not int or value <= 0 for value in size):
            raise ValueError("invalid_game_client_dimensions")
        object.__setattr__(self, "client_size", size)

    @property
    def mode(self):
        return "native" if self.client_size == CALIBRATED_SIZE else "auto_calibration"

    @property
    def control_supported(self):
        return self.mode == "native"

    @property
    def control_reason(self):
        return None if self.control_supported else "game_client_dimensions_not_control_validated"

    @property
    def scaled_routines(self):
        """Routines allowed here although the client size is not the native one."""
        return () if self.control_supported else SCALED_ROUTINES

    @property
    def input_supported(self):
        return self.control_supported or bool(self.scaled_routines)

    def routine_supported(self, name):
        return self.control_supported or name in self.scaled_routines

    def metadata(self):
        return {"discovery": "physical_client_rectangle", "client_size": self.client_size,
            "calibrated_size": CALIBRATED_SIZE, "profile": PROFILE, "mode": self.mode,
            "registration_required": not self.control_supported,
            "control_supported": self.control_supported, "control_reason": self.control_reason,
            "scaled_routines": list(self.scaled_routines)}


class StartupHudRecognizer:
    """Compose independent game observation and asteroid-specific calibration.

    Ship instruments read the original image before target registration. Their
    display readings never replace the validated fields consumed by routines.
    """
    def __init__(self, client_size, *, profile=PROFILE, mining_enabled_provider=lambda: True,
                 hud_scale=None):
        """`hud_scale`: the window's shared startup calibration (HudScaleTracker)."""
        if profile != PROFILE:
            raise ValueError("startup_requires_explicit_large_hud_profile")
        self.layout = StartupLayout(client_size)
        self._mining_reader = None
        self.mining_enabled_provider = mining_enabled_provider
        self.profile = profile
        fonts = load_hud_reader(profile)._large
        self.calibrator = HudAnchorCalibrator(fonts)
        self.game_state = GameStateReader(fonts)
        self.selected_target = SelectedTargetReader(self.game_state.reader)
        self.hud_layout = HudLayoutMonitor(fonts.data['hull_box'])
        self.hud_scale = hud_scale if hud_scale is not None else HudScaleTracker()
        self.scaled = ScaledHudReader()

    @property
    def reader(self):
        if self._mining_reader is None:
            self._mining_reader = MiningHudRecognizer(self.profile)
        return self._mining_reader

    @reader.setter
    def reader(self, value):
        self._mining_reader = value

    def __call__(self, sample):
        if callable(getattr(sample, "to_image", None)):
            image = sample.to_image().convert("RGB")
        else:
            with Image.open(sample.path) as opened:
                image = opened.convert("RGB")
        source_size = image.size
        source_image = image
        reason = ("layout_profile_mismatch" if sample.layout != self.profile else
                  "startup_client_dimensions_changed" if source_size != self.layout.client_size else None)
        source_reason = reason
        geometry = getattr(sample, "geometry", None)
        context = (getattr(sample, "session_epoch", None), sample.layout, source_size, geometry,
                   getattr(sample, "source_id", None))
        sequence = getattr(sample, "acquisition_sequence", None)
        # The upper-left HUD at a factor measured per frame and confirmed across
        # frames. At the native size the profile's boxes serve unless the game
        # draws its HUD at another factor (its HUD now follows the window height:
        # 0.866 at 2560 x 1440 on 2026-10-26); then the scaled readers do.
        # The factor also replaces the guessed scales of the ship and mining searches.
        scale = scaled = None
        if source_reason:
            scale_field = FieldValue(None, sample.acquired_at, False, source_reason)
        else:
            # Keyed by window, not capture session: routine captures share it.
            status = self.hud_scale.update(source_image, context=(sample.layout, source_size, geometry))
            scale = status['scale']
            # Native only within NATIVE_BAND: live 2026-11-22, a HUD set to 1.0099 counted as native
            # under the 2% change band, and the fixed boxes, 3 px off, read no hull or speed.
            # A HUD found too small or too large keeps its reason for the panel (hud_scale.OUTSIDE).
            outside = status.get('reason') in ('hud_too_small', 'hud_too_large')
            if self.layout.control_supported and not outside and (scale is None or abs(scale - 1) <= NATIVE_BAND):
                scale = None
                # Unmeasured, the reason stays: the panel names it when the hull does not read either.
                status = {**status, 'scale': 1., 'status': 'native',
                          'reason': status.get('reason') if scale is None else None}
            scale_field = FieldValue(status, sample.acquired_at)
            if scale is not None:
                scaled = self.scaled.read(source_image, scale)
        # Even before confirmation, this frame's detected factor beats guessing.
        detected = scale or (scale_field.value or {}).get('frame_scale') if scale_field.valid else None
        measured = (detected,) if detected else None
        if source_reason:
            self.game_state.reset(source_reason)
            ship_field = FieldValue(None, sample.acquired_at, False, source_reason)
        elif scaled is not None:
            ship_field = FieldValue(scaled_ship(scaled), sample.acquired_at)
        else:
            ship_field = FieldValue(self.game_state.read(source_image, context=context, sequence=sequence,
                observed_at=sample.acquired_at, scales=measured), sample.acquired_at)
        mining_enabled = self.mining_enabled_provider() is True
        if not mining_enabled:
            reason = reason or 'mining_feature_disabled'
        fields = None
        try:
            if reason:
                self.calibrator.reset(reason)
            elif scaled is not None:
                fields, evidence = scaled_fields(scaled, sample.acquired_at), {"reasons": []}
                image = None
            elif not self.layout.control_supported:
                if sequence is None:
                    self.calibrator.reset("capture_identity_required_for_calibration")
                    image = None
                else:
                    image = self.calibrator.update(image, context=context, sequence=sequence,
                                                   observed_at=sample.acquired_at, scales=measured)
                if image is None:
                    reason = self.calibrator.reason
            if not reason and fields is None:
                normalized = SimpleNamespace(layout=sample.layout, acquired_at=sample.acquired_at,
                                             to_image=lambda: image)
                result = self.reader(normalized)
                fields = dict(result.fields)
                evidence = dict(fields["ocr_evidence"].value)
                reason = result.reason
                if self.layout.control_supported:
                    native_card_fallback(fields, self.scaled, source_image, sample.acquired_at)
        except Exception as exc:
            reason = 'mining_recognition_failed: ' + type(exc).__name__
            self.calibrator.reset(reason)
            fields = None
        if fields is None:
            fields = {name: FieldValue(None, sample.acquired_at, False, reason)
                      for name in (*HUD_FIELDS, *MINING_FIELDS)}
            evidence = {"reasons": [reason]}
            # Missing target anchors are field-level recognition failures;
            # they do not make the independently captured game image unhealthy.
        healthy = source_reason is None
        fields["ship_telemetry"] = ship_field
        # Fixed boxes only fit the native client and HUD; scaled HUDs register their own.
        if source_reason or scaled is not None or not self.layout.control_supported:
            self.hud_layout.reset()
            fields['hud_layout'] = FieldValue(None, sample.acquired_at, False, source_reason or (
                'measured_hud_scale' if scaled is not None else 'native_client_size_required'))
        else:
            fields['hud_layout'] = FieldValue(self.hud_layout.update(source_image, ship_field.value,
                context=context, sequence=sequence), sample.acquired_at)
        fields['hud_scale'] = scale_field
        fields['selected_target'] = (FieldValue(None, sample.acquired_at, False, source_reason)
            if source_reason else FieldValue(self.selected_target.read(source_image, scale), sample.acquired_at))
        # Squadmates' target buttons: the click points Auto-fight selects targets with.
        if source_reason:
            fields['squad_targets'] = FieldValue(None, sample.acquired_at, False, source_reason)
        elif self.layout.control_supported and scale is None:
            fields['squad_targets'] = FieldValue(read_squad_targets(source_image), sample.acquired_at)
        elif scale is None:
            fields['squad_targets'] = FieldValue(None, sample.acquired_at, False,
                                                 fields['hud_scale'].value['reason'] or 'hud_scale_unverified')
        else:
            fields['squad_targets'] = FieldValue(read_squad_targets(source_image, scale), sample.acquired_at)
        fields['features'] = FieldValue({'mining': {'enabled': mining_enabled,
            'reason': reason}}, sample.acquired_at)
        evidence.update(source_frame_size=source_size,
            recognition_frame_size=CALIBRATED_SIZE if image is not None and not reason else source_size,
            startup_layout=self.layout.metadata(),
            startup_calibration=({"status": "registered", "method": "measured_hud_scale", "scale": scale,
                                  "routines": list(SCALED_ROUTINES)} if scale is not None else
                                 {"status": "existing_profile", "validation": "native_profile_size"}
                                 if self.layout.control_supported else
                                 {**self.calibrator.metadata(), "measured_hud_scale": scale_field.value}),
            resampling=("scaled_hud_readers" if scaled is not None else
                        "registered_hud_regions" if not self.layout.control_supported and not reason else "none"),
            resampling_validation=("measured_hud_scale" if scaled is not None else
                                   "native_profile_size" if self.layout.control_supported else "experimental_unvalidated"))
        fields["ocr_evidence"] = FieldValue(evidence, sample.acquired_at)
        return RecognitionResult(source_size, fields, healthy, reason)


CARD_FALLBACK = ("distance", "target_identity", "target_max_hp", "target_current_hp")


def native_card_fallback(fields, scaled, image, observed_at):
    """A selected asteroid's range and HP from the scaled readers at factor 1, where the native
    reader's fixed pixel layouts give none. Live 2026-11-27 in Hatir, most clicked rocks dropped:
    a part-mined rock's HP ("1858/3446", the red fill ending under the digits) failed the native
    separator check, and a planetoid behind the card hid its range; the range under the rock's
    bracket and the scaled card text read both."""
    if (fields.get("asteroid_selected") is None or fields["asteroid_selected"].value is not True
            or all(fields[name].valid for name in CARD_FALLBACK if name in fields)):
        return
    raw = scaled.target(image, 1.)
    if not raw["asteroid_selected"] and not (fields["target_identity"].valid and raw["distance"] is not None):
        return  # no ASTEROID title read: only a range under the selected bracket is taken
    for name in CARD_FALLBACK:
        if name in fields and not fields[name].valid and raw.get(name) is not None:
            fields[name] = FieldValue(raw[name], observed_at)


def scaled_fields(raw, observed_at):
    """Routine fields from ScaledHudReader output, with the native reader's meanings."""
    fields = {}
    for name in HUD_FIELDS:
        value = raw.get(name)
        reason = None if value is not None else (
            "asteroid_title_not_verified" if name.startswith("target_") and not raw["asteroid_selected"]
            else "unreadable_or_absent")
        fields[name] = FieldValue(value, observed_at, value is not None, reason)
    for name in MINING_FIELDS:
        fields[name] = FieldValue(None, observed_at, False, "mining_recognizer_not_validated:" + name)
    return fields


def scaled_ship(raw):
    """Display-only ship instruments from the scaled readers."""
    reasons = {name: "unreadable" for name, key in (("hull", "hull_current"), ("energy", "energy_current"),
                                                     ("speed", "speed")) if raw.get(key) is None}
    return dict(profile="scaled-ship-telemetry", display_only=True, speed=raw.get("speed"),
                hull_current=raw.get("hull_current"), hull_max=raw.get("hull_max"),
                energy_current=raw.get("energy_current"), energy_max=raw.get("energy_max"), reasons=reasons,
                calibration={"status": "measured_hud_scale", "scale": raw.get("hud_scale")})
