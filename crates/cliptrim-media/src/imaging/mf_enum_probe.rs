//! HEVC デコーダ MFT の登録調査。

#![cfg(all(test, windows))]

use windows::Win32::Media::MediaFoundation::*;

#[test]
fn enumerate_hevc_decoders() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
        MFStartup(MF_VERSION, 0).expect("MFStartup");

        // HEVC のサブタイプ GUID を作る: MFVideoFormat_HEVC = "HEVC" FourCC
        let hevc = windows::core::GUID::from_u128(0x43564548_0000_0010_8000_00aa00389b71);
        let mut input_type: *mut IMFAttributes = std::ptr::null_mut();
        // MFTEnumEx に渡す検索条件は category + subtype
        let flags = MFT_ENUM_FLAG(
            MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
        );
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: hevc,
        };
        let mut count = 0u32;
        let mut activate: *mut Option<IMFActivate> = std::ptr::null_mut();
        let result = MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input),
            None,
            &mut activate,
            &mut count,
        );
        eprintln!("MFTEnumEx HEVC decoder: result={result:?} count={count}");
        if result.is_ok() && count > 0 {
            let activates = std::slice::from_raw_parts(activate, count as usize);
            for act in activates.iter().flatten() {
                match act.GetGUID(&MFT_TRANSFORM_CLSID_Attribute) {
                    Ok(clsid) => eprintln!("decoder clsid: {clsid:?}"),
                    Err(e) => eprintln!("decoder (clsid 不明): {e}"),
                }
            }
            // CoTaskMemFree は windows crate がオブジェクトで包んでいるはずだが
            // activate 配列そのものの解放は必要
            windows::Win32::System::Com::CoTaskMemFree(Some(activate as *const _));
        }
        let _ = MFShutdown();
    }
}
