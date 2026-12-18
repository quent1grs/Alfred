//! Réveil par fusion de confiance (`WakeFusion`) : la voix de Monsieur (branche biométrique) et le mot « Alfred »
//! (branche lexicale) sont jugés **ensemble**, sur la même fenêtre glissante, au lieu qu'un petit modèle de
//! transcription oppose son veto à la fin.
//!
//! - Branche biométrique : ReDimNet2+ et AS-Norm sur le son après annulation d'écho, sans extraction de voix. Le
//!   seuil du réveil ne descend jamais sous [`crate::speaker::WAKE_FLOOR`] (4,5).
//! - Branche lexicale : le détecteur d'openWakeWord (alignement DTW, toutes les 80 ms) et Parakeet TDT v3 sur la
//!   fenêtre du mot.
//!
//! **Aucun réveil sans Parakeet.** Le détecteur du mot n'est qu'un pré-filtre qui propose un candidat ; Parakeet
//! doit transcrire « Alfred » (ou une des rares graphies admises, [`crate::text::wake_request`]) avant que
//! l'écoute s'ouvre. Le 16/12 de 09:16 à 09:33, les dix réveils accordés étaient tous passés par l'ancien
//! raccourci sans Parakeet (Mac silencieux, mot 0,130–0,149 sous le seuil appris de 0,15, voix 4,6–10,7) alors
//! que Monsieur parlait avec des collègues sans dire « Alfred ». Plus de mot « approchant » non plus : Parakeet
//! entend « Alfred » ou rien.
//!
//! Le plafond DTW ne sert qu'à **consulter** Parakeet (voix déjà reconnue) : 0,19 au calme, 0,22 quand le Mac
//! joue du son (les « Alfred » de Monsieur tombent entre 0,152 et 0,161 au calme).
//!
//! Le meilleur pic d'une phrase ([`PhrasePeak`]) est gardé jusqu'à l'avis de Parakeet : un nouveau calcul de la
//! voix plus tard dans la phrase (souvent sur la fin, sans le mot) ne l'écrase jamais.

/// Plafond DTW au-delà duquel Parakeet n'est pas consulté (voix reconnue), au calme et quand le Mac joue du son.
pub const DTW_CEILING: f32 = 0.19;
pub const DTW_CEILING_AEC: f32 = 0.22;
/// Plafond DTW d'une **phrase** où le détecteur de voix a entendu de la parole après annulation d'écho, dite
/// par Monsieur (voix ≥ seuil) : jusque-là, Parakeet tranche. Pendant une vidéo, le détecteur du mot se trompe
/// de distance (voix plus faible, reste d'écho) ; la vidéo seule n'ouvre jamais de phrase (micro ≈ 0,0005 après
/// annulation), donc ni l'empreinte ni Parakeet ne tournent pour elle.
pub const SPEECH_DTW_CEILING: f32 = 0.30;
/// Marge au-dessus du seuil de la voix pour la juger « nettement » reconnue : en unités AS-Norm (écarts au-dessus
/// des voix proches de la cohorte), et en cosinus brut pour une empreinte d'avant AS-Norm.
pub const STRONG_MARGIN_AS_NORM: f32 = 1.5;
pub const STRONG_MARGIN_COSINE: f32 = 0.10;
/// Voix « nette » en AS-Norm : jamais sous [`crate::speaker::WAKE_CONFIDENT`] (6,5), quelle que soit la marge.
pub const STRONG_BIO_AS_NORM: f32 = crate::speaker::WAKE_CONFIDENT;

/// Plafond DTW du moment. `cancelling` : l'annuleur retire du son du Mac (voir `SystemEcho::cancelling`).
pub fn dtw_ceiling(cancelling: bool) -> f32 {
    if cancelling { DTW_CEILING_AEC } else { DTW_CEILING }
}

/// Avis de Parakeet sur le début de la phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lexical {
    /// « Alfred » (ou une des rares graphies admises : « Al Fred », « Alfrède »…).
    Heard,
    /// Pas d'« Alfred ».
    Missed,
}

/// Ce que chaque branche sait au moment de juger.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WakeInputs {
    /// Meilleure distance DTW à un « Alfred » de Monsieur (`None` : pas de détecteur appris).
    pub dtw: Option<f32>,
    /// Seuil DTW appris (strict) et seuil du moment (assoupli quand du son du Mac reste sous l'annulation).
    pub dtw_strict: f32,
    pub dtw_relaxed: f32,
    /// Plafond DTW du moment ([`dtw_ceiling`]).
    pub dtw_ceiling: f32,
    /// Score de la voix (AS-Norm ou cosinus) et seuil, si l'empreinte est apprise et calculée.
    pub bio: Option<f32>,
    pub bio_threshold: Option<f32>,
    /// Marge « nettement reconnue » (voir [`strong_margin`]).
    pub strong_margin: f32,
    /// Avis de Parakeet sur la fenêtre du mot. `None` : pas encore demandé.
    pub lexical: Option<Lexical>,
    /// Phrase entière où le détecteur de voix a entendu de la parole (après annulation d'écho) : le mot peut
    /// aller jusqu'à [`SPEECH_DTW_CEILING`] avant Parakeet.
    pub speech: bool,
    /// Le Mac joue du son (vidéo, musique : `SystemEcho::cancelling`). Parakeet est obligatoire de toute façon ;
    /// le plafond du mot ([`dtw_ceiling`]) en dépend.
    pub playing: bool,
}

/// Pourquoi le réveil a été accordé (journal et Alfred Medic).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Voix nettement reconnue, mot confirmé par Parakeet.
    StrongVoice,
    /// Voix reconnue, mot confirmé par Parakeet.
    VoiceAndTranscript,
    /// Sans empreinte : seuil DTW strict et Parakeet d'accord.
    StrictLexical,
}

impl Why {
    pub fn label(self) -> &'static str {
        match self {
            Why::StrongVoice => "voix nette",
            Why::VoiceAndTranscript => "voix + transcription",
            Why::StrictLexical => "mot strict (empreinte à apprendre)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Wake(Why),
    /// Il manque l'avis de Parakeet sur le début de la phrase.
    NeedTranscript,
    Reject,
}

/// Marge « nettement reconnue » selon le type d'empreinte.
pub fn strong_margin(as_norm: bool) -> f32 {
    if as_norm { STRONG_MARGIN_AS_NORM } else { STRONG_MARGIN_COSINE }
}

/// Seconde chance de Parakeet (17/12, 17:18–17:19) : quand le Mac joue du son, l'annulation d'écho hache les
/// consonnes et Parakeet entend « Elle fait... elle » ou « Et fait, Keltonfetil » là où l'empreinte (5,07 à 8,63) et
/// le mot (0,135 à 0,189) reconnaissaient Monsieur disant « Alfred ». Avec cette double preuve forte (voix au moins
/// [`SECOND_CHANCE_BIO`], mot au plus [`SECOND_CHANCE_DTW`]), un premier refus de Parakeet n'est pas définitif : la
/// phrase entière lui est soumise une seconde fois (plus de contexte autour du mot). Jamais quand le Mac est silencieux,
/// et jamais de réveil sans « Alfred » entendu par Parakeet.
pub const SECOND_CHANCE_BIO: f32 = 5.0;
pub const SECOND_CHANCE_DTW: f32 = 0.16;

/// Un refus de Parakeet mérite-t-il une seconde écoute (voir [`SECOND_CHANCE_BIO`]) ?
pub fn second_chance(i: &WakeInputs) -> bool {
    i.playing && i.lexical == Some(Lexical::Missed) && i.bio.is_some_and(|b| b >= SECOND_CHANCE_BIO) && i.dtw.is_some_and(|d| d <= SECOND_CHANCE_DTW)
}

/// Filet de sécurité de Parakeet quand le Mac joue du son : la voix de la vidéo reste en partie dans la sortie douce
/// de l'annuleur et brouille le mot. Si Parakeet n'entend pas « Alfred » alors que la voix (au moins
/// [`VOXLOCK_BIO`]) et le mot (au plus [`VOXLOCK_DTW`]) désignent Monsieur, l'extrait passe par VoxLock (sa voix
/// seule, d'après son échantillon) puis revient à Parakeet, sur la tâche de Parakeet, jamais dans la boucle du
/// micro. Le réveil exige toujours « Alfred » entendu.
pub const VOXLOCK_BIO: f32 = 3.5;
pub const VOXLOCK_DTW: f32 = 0.19;

/// Un refus de Parakeet sur ces entrées mérite-t-il l'essai VoxLock (voir [`VOXLOCK_BIO`]) ? L'avis de Parakeet
/// n'est pas encore connu quand l'extrait part : la tâche ne fait l'essai qu'après un refus.
pub fn voxlock_retry(i: &WakeInputs) -> bool {
    i.playing && i.lexical != Some(Lexical::Heard) && i.bio.is_some_and(|b| b >= VOXLOCK_BIO) && i.dtw.is_some_and(|d| d <= VOXLOCK_DTW)
}

/// La décision conjointe.
pub fn decide(i: &WakeInputs) -> Verdict {
    let ceiling = i.dtw_ceiling.max(i.dtw_relaxed);
    let as_norm = i.strong_margin == STRONG_MARGIN_AS_NORM;
    match (i.bio, i.bio_threshold) {
        (Some(bio), Some(th)) => {
            if bio < th {
                return Verdict::Reject;
            }
            let strong = if as_norm { (th + i.strong_margin).max(STRONG_BIO_AS_NORM) } else { th + i.strong_margin };
            let why = if bio >= strong { Why::StrongVoice } else { Why::VoiceAndTranscript };
            // jusqu'où Parakeet est consulté : sans limite pour une voix nette, sinon le plafond du moment (ou
            // 0,30 sur une phrase entendue)
            let ask = bio >= strong || i.dtw.is_none_or(|d| d <= ceiling || (i.speech && d <= SPEECH_DTW_CEILING));
            if !ask {
                return Verdict::Reject;
            }
            // Parakeet a toujours le dernier mot : jamais de réveil sans son « Alfred »
            match i.lexical {
                Some(Lexical::Heard) => Verdict::Wake(why),
                Some(Lexical::Missed) => Verdict::Reject,
                None => Verdict::NeedTranscript,
            }
        }
        // empreinte pas apprise (ou modèle indisponible) : le mot doit passer le seuil strict, et Parakeet confirmer
        // sans hésitation
        _ => match i.dtw {
            Some(d) if d > i.dtw_strict => Verdict::Reject,
            _ => match i.lexical {
                Some(Lexical::Heard) => Verdict::Wake(Why::StrictLexical),
                Some(_) => Verdict::Reject,
                None => Verdict::NeedTranscript,
            },
        },
    }
}

/// Pic d'une phrase qui attend Parakeet : les entrées du meilleur candidat et la position (échantillons bruts
/// depuis le début de l'écoute) du meilleur pas du mot, centre de la fenêtre envoyée à Parakeet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Peak {
    pub inputs: WakeInputs,
    pub end: u64,
}

/// Mémoire du réveil sur la phrase en cours : la voix la plus haute et le mot le plus proche des candidats « en
/// attente de la transcription ». Le cas réel du 16/12 à 07:55:32 : voix 7,25 et mot 0,155 en milieu de phrase,
/// puis la voix recalculée sur la fenêtre et en fin de phrase (0,32 puis 1,16, sans le mot) refusait sans jamais
/// consulter Parakeet.
#[derive(Debug, Default)]
pub struct PhrasePeak {
    peak: Option<Peak>,
    /// Pic déjà confié à Parakeet (son avis est attendu).
    pub sent: bool,
    /// Parakeet a déjà refusé un pic de cette phrase.
    pub judged: bool,
    /// Mot le plus proche de toute la phrase (distance, position), même d'un candidat refusé : le 16/12 à
    /// 11:23:21, le vrai « Alfred » (0,160) a été refusé faute de voix (1,52, la fenêtre de l'empreinte encore
    /// pleine de vidéo), puis la voix a passé le seuil 0,6 s plus loin sur un mot à 0,198 ; la fenêtre envoyée à
    /// Parakeet était centrée sur ce dernier, après « Alfred », et Parakeet n'a rien entendu.
    word: Option<(f32, u64)>,
}

impl PhrasePeak {
    /// Un candidat jugé en flux : retenu s'il attend Parakeet (voix = la plus haute, mot = le plus proche, position
    /// = celle du mot le plus proche). Ignoré une fois le pic confié à Parakeet.
    pub fn note(&mut self, i: &WakeInputs, v: Verdict, end: u64) {
        if self.sent {
            return;
        }
        if let Some(d) = i.dtw
            && self.word.is_none_or(|(w, _)| d < w)
        {
            self.word = Some((d, end));
        }
        if v != Verdict::NeedTranscript {
            return;
        }
        self.peak = Some(match self.peak {
            None => Peak { inputs: *i, end },
            Some(p) => {
                let mut m = p.inputs;
                if i.bio > m.bio {
                    (m.bio, m.bio_threshold, m.strong_margin) = (i.bio, i.bio_threshold, i.strong_margin);
                }
                let closer = match (i.dtw, m.dtw) {
                    (Some(a), Some(b)) => a < b,
                    (Some(_), None) => true,
                    _ => false,
                };
                if closer {
                    m.dtw = i.dtw;
                }
                m.playing |= i.playing;
                m.dtw_ceiling = m.dtw_ceiling.max(i.dtw_ceiling);
                m.dtw_relaxed = m.dtw_relaxed.max(i.dtw_relaxed);
                Peak { inputs: m, end: if closer { end } else { p.end } }
            }
        });
    }

    /// Le pic, centré sur le mot le plus proche de la phrase (voir `word`).
    pub fn peak(&self) -> Option<Peak> {
        let mut p = self.peak?;
        if let Some((d, end)) = self.word
            && p.inputs.dtw.is_none_or(|x| d < x)
        {
            (p.inputs.dtw, p.end) = (Some(d), end);
        }
        Some(p)
    }

    /// Fin de phrase : les entrées à juger. Avec un pic, ses entrées (voix : la plus haute du pic et de la phrase,
    /// jamais plus basse) ; sinon celles de la phrase.
    pub fn at_end(&self, phrase: WakeInputs) -> WakeInputs {
        match self.peak {
            Some(p) => {
                let mut m = p.inputs;
                if phrase.bio > m.bio {
                    (m.bio, m.bio_threshold) = (phrase.bio, phrase.bio_threshold);
                }
                m.speech = true;
                m
            }
            None => phrase,
        }
    }

    /// Avis de Parakeet reçu : réveil accordé ou pic refusé (la phrase peut encore proposer un autre pic).
    pub fn answered(&mut self, woke: bool) {
        self.peak = None;
        self.word = None;
        self.sent = false;
        self.judged |= !woke;
    }

    /// Nouvelle phrase.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Lexical::*;

    /// 17/12 : voix 5,072 / mot 0,159 et voix 8,627 / mot 0,135, Mac qui joue, Parakeet « Et fait, Keltonfetil. » :
    /// seconde écoute ; jamais au calme, ni sur une voix ou un mot moyens, et la seconde écoute doit entendre « Alfred ».
    #[test]
    fn a_strong_voice_and_word_get_a_second_listen_only_while_the_mac_plays() {
        let i = |bio: f32, dtw: f32, playing: bool| WakeInputs { bio: Some(bio), dtw: Some(dtw), bio_threshold: Some(crate::speaker::wake_floor(playing)), lexical: Some(Missed), playing, ..base() };
        assert!(second_chance(&i(5.072, 0.159, true)));
        assert!(second_chance(&i(8.627, 0.135, true)));
        assert!(!second_chance(&i(8.627, 0.135, false)), "Mac silencieux : refus définitif");
        assert!(!second_chance(&i(4.347, 0.144, true)), "voix sous 5,0");
        assert!(!second_chance(&i(8.627, 0.189, true)), "mot au-delà de 0,16");
        assert!(!second_chance(&WakeInputs { lexical: Some(Heard), ..i(8.627, 0.135, true) }));
        // la seconde écoute est une nouvelle consultation : elle réveille seulement si Parakeet entend « Alfred »
        let retry = WakeInputs { lexical: None, ..i(5.072, 0.159, true) };
        assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..retry }), Verdict::Reject);
        assert!(matches!(decide(&WakeInputs { lexical: Some(Heard), ..retry }), Verdict::Wake(_)));
    }

    /// VoxLock seulement quand le Mac joue, avec une voix d'au moins 3,5 et un mot d'au plus 0,19 ; jamais de réveil
    /// sans « Alfred » entendu, même après VoxLock.
    #[test]
    fn voxlock_only_while_the_mac_plays_with_voice_and_word() {
        let i = |bio: f32, dtw: f32, playing: bool| WakeInputs { bio: Some(bio), dtw: Some(dtw), bio_threshold: Some(crate::speaker::wake_floor(playing)), playing, ..base() };
        assert!(voxlock_retry(&i(4.561, 0.155, true)), "17:47:55 : « Aux Redi. » à 4,561");
        assert!(voxlock_retry(&i(3.5, 0.19, true)));
        assert!(!voxlock_retry(&i(4.561, 0.155, false)), "Mac silencieux : jamais");
        assert!(!voxlock_retry(&i(3.49, 0.155, true)), "voix sous 3,5");
        assert!(!voxlock_retry(&i(4.561, 0.191, true)), "mot au-delà de 0,19");
        assert!(!voxlock_retry(&WakeInputs { bio: None, ..i(4.561, 0.155, true) }), "voix inconnue");
        assert!(!voxlock_retry(&WakeInputs { lexical: Some(Heard), ..i(4.561, 0.155, true) }), "Parakeet a déjà entendu");
        assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..i(4.561, 0.155, true) }), Verdict::Reject);
    }

    /// Seuil de voix au réveil (plancher AS-Norm de 4,5), seuil du mot appris 0,12.
    fn base() -> WakeInputs {
        WakeInputs { dtw: Some(0.30), dtw_strict: 0.12, dtw_relaxed: 0.15, dtw_ceiling: DTW_CEILING, bio: None, bio_threshold: Some(crate::speaker::WAKE_FLOOR), strong_margin: STRONG_MARGIN_AS_NORM, lexical: None, speech: false, playing: false }
    }

    /// Avis de Parakeet tel que `home.rs` le tire du texte transcrit.
    fn heard(text: &str) -> Lexical {
        if crate::text::wake_request(text).is_some() { Heard } else { Missed }
    }

    /// Les dix faux réveils du 16/12 entre 09:16 et 09:33 (Monsieur parle avec des collègues, Mac silencieux, mot
    /// sous le seuil appris) : passés sans Parakeet, ils attendent maintenant son « Alfred ».
    #[test]
    fn no_wake_ever_without_parakeet() {
        let real = [(6.088, 0.142), (5.766, 0.147), (5.897, 0.130), (8.236, 0.144), (4.636, 0.140), (10.705, 0.147), (4.761, 0.145), (10.221, 0.149), (6.098, 0.149), (9.033, 0.148), (5.094, 0.148)];
        for (bio, dtw) in real {
            let i = WakeInputs { bio: Some(bio), dtw: Some(dtw), dtw_relaxed: 0.15, ..base() };
            assert_eq!(decide(&i), Verdict::NeedTranscript, "voix {bio}, mot {dtw}");
            assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..i }), Verdict::Reject, "voix {bio}, mot {dtw}");
        }
        // le meilleur cas possible (voix 13, mot 0,02, Mac silencieux) : Parakeet quand même
        let best = WakeInputs { bio: Some(13.0), dtw: Some(0.02), ..base() };
        assert_eq!(decide(&best), Verdict::NeedTranscript);
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..best }), Verdict::Wake(Why::StrongVoice));
    }

    /// Conversation courante avec une voix très sûre (9,0) et un mot parfait (0,09) au calme : seul « Alfred » réveille.
    #[test]
    fn everyday_talk_never_wakes_even_in_my_voice() {
        let i = WakeInputs { bio: Some(9.0), dtw: Some(0.09), ..base() };
        for said in ["En fait", "après", "Ça marche ?", "C'est frais", "prêt", "un frère", "offert", "c'est vrai", "Fred", "elle fred", "à fred", "alfrè", "Maxime. Max", "Ben non.", "La suite du commun.", ""] {
            assert_eq!(decide(&WakeInputs { lexical: Some(heard(said)), ..i }), Verdict::Reject, "« {said} »");
        }
        for said in ["Alfred, quelle heure est-il ?", "alfrède", "Al Fred, la météo"] {
            assert_eq!(decide(&WakeInputs { lexical: Some(heard(said)), ..i }), Verdict::Wake(Why::StrongVoice), "« {said} »");
        }
    }

    /// Le Mac joue du son : plancher de la voix à 3,0 (le suppresseur d'AEC3 tire la voix de Monsieur vers 3–4 en
    /// double-talk, 3,677 le 16/12 à 14:23:47), pour **consulter** Parakeet seulement. La vidéo du 15/12 à 21:29
    /// (voix 3,80, mot 0,173) va donc à Parakeet, et son « non » refuse : jamais de réveil sans « Alfred ».
    #[test]
    fn video_voice_with_a_loose_word_never_wakes_alone() {
        let playing = |bio: f32, dtw: f32| WakeInputs { bio: Some(bio), dtw: Some(dtw), dtw_relaxed: 0.18, dtw_ceiling: DTW_CEILING_AEC, playing: true, bio_threshold: Some(crate::speaker::wake_floor(true)), ..base() };
        let video = playing(3.80, 0.173);
        assert_eq!(decide(&video), Verdict::NeedTranscript, "3,80 pendant une vidéo : Parakeet consulté");
        assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..video }), Verdict::Reject);
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..video }), Verdict::Wake(Why::VoiceAndTranscript));
        // Monsieur en double-talk (14:23:47) : consulté
        assert_eq!(decide(&playing(3.677, 0.19)), Verdict::NeedTranscript);
        // les voix de vidéo du 16/12 au matin (3,5 à 5,1, mot 0,14 à 0,20) : toutes à Parakeet, aucune réveille seule
        for (bio, dtw) in [(3.537, 0.184), (3.855, 0.189), (4.25, 0.199), (4.315, 0.191), (4.684, 0.192), (4.613, 0.198), (5.134, 0.139)] {
            let i = playing(bio, dtw);
            assert_eq!(decide(&i), Verdict::NeedTranscript, "voix {bio}, mot {dtw}");
            assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..i }), Verdict::Reject, "voix {bio}, mot {dtw}");
        }
        // sous 3,0 même pendant une vidéo : refusé sans Parakeet
        assert_eq!(decide(&playing(2.536, 0.141)), Verdict::Reject);
        // Mac silencieux : plancher 4,5, la même voix à 3,80 est refusée net
        assert_eq!(crate::speaker::wake_floor(false), crate::speaker::WAKE_FLOOR);
        let calm = WakeInputs { playing: false, dtw_ceiling: DTW_CEILING, bio_threshold: Some(crate::speaker::wake_floor(false)), ..video };
        assert_eq!(decide(&calm), Verdict::Reject, "3,80 au calme : sous 4,5");
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..calm }), Verdict::Reject);
    }

    #[test]
    fn whether_the_mac_plays_or_not_parakeet_confirms() {
        let i = WakeInputs { bio: Some(7.6), dtw: Some(0.10), playing: true, ..base() };
        for i in [i, WakeInputs { playing: false, ..i }, WakeInputs { playing: false, bio: Some(5.0), ..i }] {
            assert_eq!(decide(&i), Verdict::NeedTranscript);
            assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..i }), Verdict::Reject);
        }
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..i }), Verdict::Wake(Why::StrongVoice));
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), bio: Some(5.0), ..i }), Verdict::Wake(Why::VoiceAndTranscript));
    }

    #[test]
    fn ceiling_widens_only_while_the_mac_plays() {
        assert_eq!(dtw_ceiling(false), 0.19);
        assert_eq!(dtw_ceiling(true), 0.22);
        // voix de 5 (reconnue, pas nette), mot à 0,21 : Parakeet seulement si le plafond est élargi
        let i = WakeInputs { bio: Some(5.0), dtw: Some(0.21), ..base() };
        assert_eq!(decide(&i), Verdict::Reject);
        assert_eq!(decide(&WakeInputs { dtw_ceiling: dtw_ceiling(true), playing: true, ..i }), Verdict::NeedTranscript);
    }

    #[test]
    fn strong_voice_asks_parakeet_beyond_the_ceiling() {
        let far = WakeInputs { bio: Some(7.6), dtw: Some(0.25), ..base() };
        assert_eq!(decide(&far), Verdict::NeedTranscript);
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..far }), Verdict::Wake(Why::StrongVoice));
        assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..far }), Verdict::Reject);
    }

    #[test]
    fn spoken_phrase_in_my_voice_reaches_parakeet_despite_a_far_word() {
        // pendant une vidéo : parole entendue, voix reconnue, mot à 0,27 (au-delà du plafond)
        let i = WakeInputs { bio: Some(5.0), dtw: Some(0.27), speech: true, playing: true, dtw_ceiling: DTW_CEILING_AEC, ..base() };
        assert_eq!(decide(&i), Verdict::NeedTranscript);
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..i }), Verdict::Wake(Why::VoiceAndTranscript));
        assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..i }), Verdict::Reject);
        // au-delà de 0,30, sans phrase entendue, ou une voix sous le plancher : jamais Parakeet
        assert_eq!(decide(&WakeInputs { dtw: Some(0.31), ..i }), Verdict::Reject);
        assert_eq!(decide(&WakeInputs { speech: false, ..i }), Verdict::Reject);
        assert_eq!(decide(&WakeInputs { bio: Some(3.8), ..i }), Verdict::Reject);
    }

    /// Au calme, les vrais « Alfred » de Monsieur (0,152 à 0,161) vont à Parakeet.
    #[test]
    fn calm_real_words_reach_parakeet() {
        for d in [0.12, 0.152, 0.155, 0.161, 0.188] {
            let i = WakeInputs { bio: Some(5.2), dtw: Some(d), ..base() };
            assert_eq!(decide(&i), Verdict::NeedTranscript, "mot {d}");
            assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..i }), Verdict::Wake(Why::VoiceAndTranscript));
        }
        assert_eq!(decide(&WakeInputs { bio: Some(5.2), dtw: Some(0.191), ..base() }), Verdict::Reject);
    }

    /// Le cas réel du 16/12 à 07:55:32 : pic voix 7,252 / mot 0,155 en milieu de phrase (« en attente de la
    /// transcription »), puis la voix recalculée tombe à 0,32 sur la fenêtre et 1,164 en fin de phrase. Le pic est
    /// gardé, envoyé à Parakeet, et son « Alfred » réveille.
    #[test]
    fn the_phrase_peak_survives_a_late_voice_score() {
        let mut pk = PhrasePeak::default();
        let at = |bio: f32| WakeInputs { bio: Some(bio), dtw: Some(0.155), ..base() };
        let v = decide(&at(7.252));
        assert_eq!(v, Verdict::NeedTranscript);
        pk.note(&at(7.252), v, 1_000);
        // nouveaux calculs plus bas : refusés, mais sans effet sur le pic
        for bio in [0.320, 0.821] {
            let v = decide(&at(bio));
            assert_eq!(v, Verdict::Reject);
            pk.note(&at(bio), v, 2_000);
        }
        let p = pk.peak().expect("pic gardé");
        assert_eq!((p.inputs.bio, p.inputs.dtw, p.end), (Some(7.252), Some(0.155), 1_000));
        // fin de phrase : voix recalculée à 1,164, jamais à la place du pic
        let end = pk.at_end(WakeInputs { speech: true, ..at(1.164) });
        assert_eq!(end.bio, Some(7.252));
        assert_eq!(decide(&end), Verdict::NeedTranscript, "envoyé à Parakeet");
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..end }), Verdict::Wake(Why::StrongVoice));
        assert_eq!(decide(&WakeInputs { lexical: Some(heard("Fred")), ..end }), Verdict::Reject, "« Fred » ne suffit plus");
        assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..end }), Verdict::Reject);
        // un mot plus proche plus tard déplace le centre de la fenêtre, la voix reste la plus haute
        let v = decide(&WakeInputs { dtw: Some(0.150), ..at(5.0) });
        pk.note(&WakeInputs { dtw: Some(0.150), ..at(5.0) }, v, 3_000);
        let p = pk.peak().unwrap();
        assert_eq!((p.inputs.bio, p.inputs.dtw, p.end), (Some(7.252), Some(0.150), 3_000));
        // confié à Parakeet : plus rien ne le change ; refusé : la phrase est jugée
        pk.sent = true;
        pk.note(&WakeInputs { dtw: Some(0.10), ..at(9.0) }, Verdict::NeedTranscript, 4_000);
        assert_eq!(pk.peak().unwrap().end, 3_000);
        pk.answered(false);
        assert!(pk.peak().is_none() && pk.judged && !pk.sent);
        pk.reset();
        assert!(!pk.judged);
    }

    /// Le cas réel du 16/12 à 11:23:21 : « Alfred » (0,160) refusé faute de voix (1,52), puis la voix passe le seuil
    /// (5,82) sur des mots plus loin (0,210 puis 0,198). La fenêtre de Parakeet reste centrée sur « Alfred ».
    #[test]
    fn the_window_stays_on_the_closest_word_of_the_phrase() {
        let mut pk = PhrasePeak::default();
        let at = |bio: f32, dtw: f32| WakeInputs { bio: Some(bio), dtw: Some(dtw), playing: true, dtw_ceiling: DTW_CEILING_AEC, dtw_relaxed: 0.18, ..base() };
        for (bio, dtw, end) in [(1.524, 0.160, 1_000), (1.153, 0.217, 4_000)] {
            let v = decide(&at(bio, dtw));
            assert_eq!(v, Verdict::Reject);
            pk.note(&at(bio, dtw), v, end);
        }
        assert!(pk.peak().is_none(), "pas de pic sans voix reconnue");
        for (bio, dtw, end) in [(5.821, 0.210, 9_000), (5.821, 0.200, 10_600), (4.864, 0.198, 14_000)] {
            let v = decide(&at(bio, dtw));
            assert_eq!(v, Verdict::NeedTranscript);
            pk.note(&at(bio, dtw), v, end);
        }
        let p = pk.peak().unwrap();
        assert_eq!((p.inputs.bio, p.inputs.dtw, p.end), (Some(5.821), Some(0.160), 1_000), "centrée sur « Alfred »");
        pk.answered(false);
        pk.reset();
        assert!(pk.peak().is_none());
    }

    #[test]
    fn another_voice_never_wakes_alfred() {
        let i = WakeInputs { bio: Some(1.2), dtw: Some(0.02), lexical: Some(Heard), ..base() };
        assert_eq!(decide(&i), Verdict::Reject);
    }

    #[test]
    fn without_voiceprint_the_word_is_strict_and_confirmed() {
        let i = WakeInputs { bio_threshold: None, ..base() };
        assert_eq!(decide(&WakeInputs { dtw: Some(0.13), ..i }), Verdict::Reject, "seuil strict, pas l'assoupli");
        assert_eq!(decide(&WakeInputs { dtw: Some(0.10), ..i }), Verdict::NeedTranscript);
        assert_eq!(decide(&WakeInputs { dtw: Some(0.10), lexical: Some(Heard), ..i }), Verdict::Wake(Why::StrictLexical));
        assert_eq!(decide(&WakeInputs { dtw: Some(0.10), lexical: Some(Missed), ..i }), Verdict::Reject);
        // ni détecteur ni empreinte : Parakeet seul
        assert_eq!(decide(&WakeInputs { dtw: None, lexical: Some(Heard), ..i }), Verdict::Wake(Why::StrictLexical));
        assert_eq!(decide(&WakeInputs { dtw: None, lexical: Some(Missed), ..i }), Verdict::Reject);
    }

    #[test]
    fn voiceprint_without_word_detector_asks_parakeet() {
        let i = WakeInputs { dtw: None, bio: Some(7.0), ..base() };
        assert_eq!(decide(&i), Verdict::NeedTranscript);
        assert_eq!(decide(&WakeInputs { lexical: Some(Heard), ..i }), Verdict::Wake(Why::StrongVoice));
        assert_eq!(decide(&WakeInputs { lexical: Some(Missed), ..i }), Verdict::Reject);
        // empreinte en cosinus (d'avant AS-Norm) : ses propres marges, Parakeet toujours
        let legacy = WakeInputs { dtw: Some(0.2), bio: Some(0.62), bio_threshold: Some(0.55), strong_margin: strong_margin(false), ..base() };
        assert_eq!(decide(&legacy), Verdict::Reject, "cosinus : 0,62 < 0,55 + 0,10, pas nette ; 0,20 au-delà du plafond");
        assert_eq!(decide(&WakeInputs { bio: Some(0.66), dtw: Some(0.11), ..legacy }), Verdict::NeedTranscript);
        assert_eq!(decide(&WakeInputs { bio: Some(0.66), dtw: Some(0.11), lexical: Some(Heard), ..legacy }), Verdict::Wake(Why::StrongVoice));
    }
}
